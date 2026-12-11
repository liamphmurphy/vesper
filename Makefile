# Vesper developer tasks. `make help` lists them.
# Vesper ships as the native macOS app (`make mac-app`); `make dev` runs the Rust API
# on the host against a local Postgres for development.
SHELL := /bin/bash

.PHONY: help signin dev-infra dev-infra-stop stop-dev dev api runner test test-worker test-rust test-mac test-mac-changed build-rust-apple build-ios gen-icons lint lint-rust check-rust-sql lint-macos lint-worker lint-vendor-agnostic lint-gates-parity build build-rust build-rust-bins build-rust-server vesper-tui reset mac-app mac-golden

help: ## List targets
	@grep -E '^[a-z-]+:.*##' $(MAKEFILE_LIST) | awk -F':.*## ' '{printf "  %-13s %s\n", $$1, $$2}'

dev-infra: ## Start a local Postgres 17 (bundled build, data in .dev/pgdata) on :5432
	@scripts/dev-postgres.sh start

dev-infra-stop: ## Stop the local dev Postgres (data is kept)
	@scripts/dev-postgres.sh stop

API_PORT ?= 8000
# A key in the environment wins over .env.
SECRETS_KEY ?= $(shell sed -n 's/^SECRETS_KEY=//p' .env 2>/dev/null)
export SECRETS_KEY
# Processes the runner runs at once; delegated runs and resumed turns share these slots.
RUNNER_MAX_CONCURRENT ?= 8
export RUNNER_MAX_CONCURRENT API_PORT

signin: ## Print a one-time link that signs a browser in to Vesper (against the dev database)
	WEB_URL=$${WEB_URL:-http://localhost:$(API_PORT)} cargo run --manifest-path rust/Cargo.toml -p vesper --bin vesper -- sign-in-link

stop-dev: ## Kill whatever is listening on the API port (left over from an earlier run)
	@for port in $(API_PORT); do \
	  pids=$$(lsof -nP -tiTCP:$$port -sTCP:LISTEN 2>/dev/null); \
	  [ -z "$$pids" ] && continue; \
	  for pid in $$pids; do echo "stopping existing process on :$$port — $$(ps -o command= -p $$pid)"; done; \
	  kill $$pids 2>/dev/null; \
	  for i in 1 2 3 4 5 6 7 8 9 10; do lsof -nP -tiTCP:$$port -sTCP:LISTEN >/dev/null 2>&1 || break; sleep 0.3; done; \
	  kill -9 $$(lsof -nP -tiTCP:$$port -sTCP:LISTEN 2>/dev/null) 2>/dev/null || true; \
	done

dev: dev-infra stop-dev ## Local Postgres + Rust API on the host (replaces any process already on the API port)
	$(MAKE) --no-print-directory api

api: ## Run the Rust server API
	export PUBLIC_URL=$${PUBLIC_URL:-http://localhost:8000} WEB_URL=$${WEB_URL:-http://localhost:$(API_PORT)}; \
	  cargo run --manifest-path rust/Cargo.toml -p vesper --bin vesper -- serve

runner: ## Run a runner on the host (RUNNER_BACKEND=microvm needs the app's kernel and rootfs; =fake needs RUNNER_CLAUDE_BIN/RUNNER_CODEX_BIN)
	RUNNER_MCP_URL=$${RUNNER_MCP_URL:-http://localhost:$(API_PORT)/mcp} \
	  cargo run --manifest-path rust/Cargo.toml -p vesper --bin vesper -- runner

test: test-rust ## Run Rust workspace tests

# No-op transition shim kept only while base-branch .vesper/gates.yaml invokes `make test-worker`.
test-worker:
	@echo "design-worker removed; design rendering runs in-process in Rust (vesper-design)"

# Rust build-speed hygiene (Knowledge: Architecture/Go server to Rust migration plan):
# link through mold on Linux when ld.mold is installed, and run tests with
# cargo-nextest when it's installed. The linker flag goes in the host target's
# rustflags only for these targets (`mold --run` isn't usable through Nix's ld
# wrapper), so make test-rust and lint-rust share one build cache with each
# other but not with plain cargo. Server-crate DB tests need TEST_DATABASE_URL;
# they skip without it locally and fail in CI or a Vesper run.
RUST_HOST := $(shell rustc -vV 2>/dev/null | sed -n 's/^host: //p')
RUST_LINK := $(if $(and $(filter Linux,$(shell uname -s)),$(shell command -v ld.mold 2>/dev/null),$(RUST_HOST)),CARGO_TARGET_$(shell echo '$(RUST_HOST)' | tr 'a-z-' 'A-Z_')_RUSTFLAGS='-C link-arg=-fuse-ld=mold',)
RUST_NEXTEST := $(shell cargo nextest --version >/dev/null 2>&1 && echo yes)

test-rust: ## Run the Rust workspace tests (client, sidecars, TUI and server crates)
ifeq ($(RUST_NEXTEST),yes)
	CARGO_BUILD_JOBS=$${CARGO_BUILD_JOBS:-2} $(RUST_LINK) cargo nextest run --manifest-path rust/Cargo.toml --workspace --no-tests=pass
	CARGO_BUILD_JOBS=$${CARGO_BUILD_JOBS:-2} $(RUST_LINK) cargo test --manifest-path rust/Cargo.toml --workspace --doc
else
	CARGO_BUILD_JOBS=$${CARGO_BUILD_JOBS:-2} $(RUST_LINK) cargo test --manifest-path rust/Cargo.toml --workspace
endif

test-mac: ## Build and run the macOS app Swift tests (macos/Makefile)
	$(MAKE) -C macos check

test-mac-changed: ## Run macOS Swift tests scoped to changed/affected suites (uses VESPER_CHANGED_FILES and VESPER_AFFECTED_TEST_FILES)
	@scripts/test-mac-changed.sh

build-rust-apple: ## Build rust/vesper-client's VesperClientFFI.xcframework + Swift bindings into macos/staged/rust-ffi (skips when unchanged)
	@scripts/build-rust-apple.sh

build-ios: build-rust-apple ## Build the iOS companion app, share extension, and widgets for iOS Simulator (unsigned)
	xcodebuild -project ios/VesperCompanion.xcodeproj -scheme VesperCompanion \
	  -destination 'generic/platform=iOS Simulator' \
	  ARCHS=arm64 ONLY_ACTIVE_ARCH=YES CODE_SIGNING_ALLOWED=NO build

XTASK_TARGET_DIR ?= $${TMPDIR:-/tmp}/vesper-xtask-target
XTASK := CARGO_TARGET_DIR="$(XTASK_TARGET_DIR)" $(RUST_LINK) cargo run -q --manifest-path rust/Cargo.toml -p xtask --

gen-icons: ## Regenerate macOS AppIcon.icns and menu bar tray template PNGs via Rust xtask (resvg)
	@$(XTASK) gen-icons

lint-macos: ## Check macOS/iOS Swift entrypoints, VesperCore Rust-boundary & LOC ratchet, and script policy
	@$(XTASK) lint-macos

# No-op transition shim kept only while base-branch .vesper/gates.yaml invokes `make lint-worker`.
lint-worker:
	@echo "design-worker removed; design rendering runs in-process in Rust (vesper-design)"

lint-rust: ## Run cargo fmt --check and clippy on the Rust workspace
	cargo fmt --manifest-path rust/Cargo.toml --all -- --check
	CARGO_BUILD_JOBS=$${CARGO_BUILD_JOBS:-2} $(RUST_LINK) cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets -- -D warnings

check-rust-sql: ## Check every Rust SQL literal against the migrated schema (needs TEST_DATABASE_URL)
	@CARGO_BUILD_JOBS=$${CARGO_BUILD_JOBS:-2} $(RUST_LINK) cargo run -q --manifest-path rust/Cargo.toml -p xtask -- check-sql

lint-vendor-agnostic: ## Verify new Vesper tooling and features are vendor-agnostic across harnesses
	@$(XTASK) lint-vendor

lint-gates-parity: ## Verify .vesper/gates.yaml v2 checks, embedded Rust paths, and CI parity
	@$(XTASK) check-gates-parity

lint: lint-rust lint-macos lint-vendor-agnostic lint-gates-parity ## Run all static lint and formatting checks

build-rust-bins: ## Build debug Rust workspace binaries using the shared mold build cache
	CARGO_BUILD_JOBS=$${CARGO_BUILD_JOBS:-2} $(RUST_LINK) cargo build --manifest-path rust/Cargo.toml --bins

build-rust: ## Build release Rust sidecar binaries (vesper-sandbox, vesper-codegraph)
	cargo build --manifest-path rust/Cargo.toml --release --bins

build-rust-server: ## Build release Rust server binaries (vesper, fake-harness)
	cargo build --manifest-path rust/Cargo.toml --release -p vesper --bin vesper -p fake-harness --bin fake-harness

vesper-tui: ## Build and install the vesper-tui binary to ~/.cargo/bin
	cargo install --path rust/vesper-tui

build: build-rust-server build-rust ## Build Rust server and Rust sidecars

reset: ## Stop the dev Postgres and delete all local dev data (.dev/pgdata, blobs)
	-@scripts/dev-postgres.sh stop
	rm -rf .dev/pgdata .dev/postgres.log .vesper-run/blobs

# The native macOS app lives in macos/.
mac-app: ## Auto-rebuild VM images if needed, build Vesper.app, and install to /Applications
	@scripts/install-mac-app.sh

# macOS guest VM golden image for personas' `mac` command (Apple Silicon only).
# Optional overrides: MACOS_GOLDEN_DIR, VESPER_MACOS_SOURCE, VESPER_USER_DATA_DIR.
mac-golden: ## Set up the macOS VM golden image for `mac` (installs tart via Homebrew if missing)
	@set -euo pipefail; \
	if [ "$$(uname -s)/$$(uname -m)" != "Darwin/arm64" ]; then \
	  echo "mac-golden needs an Apple Silicon Mac (Darwin/arm64)." >&2; exit 1; \
	fi; \
	pkgs=""; \
	command -v tart >/dev/null 2>&1 || pkgs="$$pkgs openai/tools/tart"; \
	if [ -n "$$pkgs" ]; then \
	  if ! command -v brew >/dev/null 2>&1; then \
	    echo "Missing prerequisites ($${pkgs# }) and Homebrew is not installed." >&2; exit 1; \
	  fi; \
	  echo "Installing prerequisites via Homebrew:$$pkgs"; \
	  brew install $$pkgs; \
	fi; \
	if [ -n "$(MACOS_GOLDEN_DIR)" ]; then \
	  deploy/microvm/macos-golden.sh "$(MACOS_GOLDEN_DIR)"; \
	else \
	  deploy/microvm/macos-golden.sh; \
	fi
