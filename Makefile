# Vesper developer tasks. `make help` lists them.
# Vesper ships as the native macOS app (`make mac-app`); `make dev` runs the Rust API
# on the host against a local Postgres for development.
SHELL := /bin/bash

.PHONY: help signin dev-infra dev-infra-stop stop-dev dev api runner test test-worker test-rust test-mac test-mac-changed build-rust-apple build-ios lint lint-rust check-rust-sql lint-rust-changed test-rust-changed build-rust-bins-changed check-rust-sql-changed gpui-check-changed lint-macos lint-vendor-agnostic lint-gpui lint-gates-parity build build-rust build-rust-bins build-rust-server vesper-tui reset mac-app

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

runner: ## Run a zero-DB runner node on the host (enroll first: RUNNER_ENROLL_TOKEN + RUNNER_SERVER_URL; never DATABASE_URL). RUNNER_BACKEND: auto|bwrap (Linux sandbox, default auto), host (unsandboxed host node) or microvm (macOS)
	env -u DATABASE_URL -u SECRETS_KEY RUNNER_BACKEND=$${RUNNER_BACKEND:-auto} RUNNER_SERVER_URL=$${RUNNER_SERVER_URL:-http://localhost:$(API_PORT)} \
	  cargo run --manifest-path rust/Cargo.toml -p vesper --bin vesper -- runner connect

test: test-rust ## Run Rust workspace tests

# No-op transition shim kept only while base-branch .vesper/gates.yaml invokes `make test-worker`.
test-worker:
	@echo "design-worker removed; design rendering runs in-process in Rust (vesper-design)"

# Rust build-speed hygiene:
# Linux targets link through mold via .cargo/config.toml so make test-rust,
# lint-rust, and plain cargo invocations all share the same sccache build cache.
# Server-crate DB tests need TEST_DATABASE_URL; they skip without it locally and
# fail in CI or a Vesper run. --no-fail-fast makes one run report every failing
# test, not only the first one with the rest of the suite left unrun.
RUST_NEXTEST := $(shell cargo nextest --version >/dev/null 2>&1 && echo yes)

test-rust: ## Run the Rust workspace tests (client, sidecars, TUI and server crates)
ifeq ($(RUST_NEXTEST),yes)
	CARGO_BUILD_JOBS=$${CARGO_BUILD_JOBS:-2} cargo nextest run --manifest-path rust/Cargo.toml --workspace --no-tests=pass --no-fail-fast
	CARGO_BUILD_JOBS=$${CARGO_BUILD_JOBS:-2} cargo test --manifest-path rust/Cargo.toml --workspace --doc
else
	CARGO_BUILD_JOBS=$${CARGO_BUILD_JOBS:-2} cargo test --manifest-path rust/Cargo.toml --workspace --no-fail-fast
endif
	CARGO_BUILD_JOBS=$${CARGO_BUILD_JOBS:-2} cargo test --manifest-path rust/contained-exec/Cargo.toml

test-mac: ## Build and test GPUI and the macOS host (macos/Makefile)
	$(MAKE) -C macos check

test-mac-changed: ## Run macOS Swift tests scoped to changed/affected suites (uses VESPER_CHANGED_FILES and VESPER_AFFECTED_TEST_FILES)
	@scripts/test-mac-changed.sh

build-rust-apple: ## Build rust/vesper-client's VesperClientFFI.xcframework + Swift bindings into macos/staged/rust-ffi (skips when unchanged)
	@scripts/build-rust-apple.sh

build-ios: build-rust-apple ## Build the iOS companion app, share extension, and widgets for iOS Simulator (unsigned)
	xcodebuild -project ios/VesperCompanion.xcodeproj -scheme VesperCompanion \
	  -destination 'generic/platform=iOS Simulator' \
	  ARCHS=arm64 ONLY_ACTIVE_ARCH=YES CODE_SIGNING_ALLOWED=NO build

XTASK_TARGET_DIR ?= .vesper-run/xtask-target
XTASK := CARGO_TARGET_DIR="$(XTASK_TARGET_DIR)" cargo run -q --manifest-path rust/Cargo.toml -p xtask --

gen-icons: ## Regenerate macOS AppIcon.icns and menu bar tray template PNGs via Rust xtask (resvg)
	@$(XTASK) gen-icons

lint-macos: ## Check macOS/iOS Swift entrypoints, VesperCore Rust-boundary & LOC ratchet, and script policy
	@$(XTASK) lint-macos

# rust/vesper-gpui is its own workspace that path-depends on the client crates,
# so a dependency change there must update its Cargo.lock too, or `make mac-app`
# fails on --locked. `cargo update --workspace --locked` checks that by
# resolving the lock (registry index only), without downloading or building GPUI.
lint-rust: ## Run cargo fmt --check, clippy, the vesper-node zero-DB dependency guard, the run-transition guard and the GPUI lockfile check
	cargo fmt --manifest-path rust/Cargo.toml --all -- --check
	cargo update --workspace --locked --manifest-path rust/vesper-gpui/Cargo.toml
	@$(XTASK) check-node-deps
	@$(XTASK) check-run-transitions
	CARGO_BUILD_JOBS=$${CARGO_BUILD_JOBS:-2} cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets -- -D warnings
	cargo fmt --manifest-path rust/contained-exec/Cargo.toml -- --check
	CARGO_BUILD_JOBS=$${CARGO_BUILD_JOBS:-2} cargo clippy --manifest-path rust/contained-exec/Cargo.toml --all-targets -- -D warnings

check-rust-sql: ## Check every Rust SQL literal against the migrated schema (needs TEST_DATABASE_URL)
	@CARGO_BUILD_JOBS=$${CARGO_BUILD_JOBS:-2} cargo run -q --manifest-path rust/Cargo.toml -p xtask -- check-sql

# CI and Vesper's PR gates both call this target with the diff base and head.
lint-vendor-agnostic: lint-gpui ## Check new code for harness compatibility and desktop UI guidelines
	@$(XTASK) lint-vendor

lint-gpui: ## Check new desktop UI against measurable interface guidelines
	@$(XTASK) lint-gpui

lint-gates-parity: ## Verify .vesper/gates.yaml v2 checks, embedded Rust paths, GitHub workflows, and CI parity
	@$(XTASK) check-gates-parity

lint: lint-rust lint-macos lint-vendor-agnostic lint-gates-parity ## Run all static lint and formatting checks

lint-rust-changed: ## Run the lint-rust checks scoped to Rust crates affected by changed files (VESPER_CHANGED_FILES or git diff)
	@VESPER_RUST_TARGET_DIR="$${CARGO_TARGET_DIR:-}" $(XTASK) rust-changed lint

test-rust-changed: ## Run Rust tests scoped to crates affected by changed files (VESPER_CHANGED_FILES or git diff)
	@VESPER_RUST_TARGET_DIR="$${CARGO_TARGET_DIR:-}" $(XTASK) rust-changed test

build-rust-bins-changed: ## Build the Rust binaries affected by changed files (VESPER_CHANGED_FILES or git diff)
	@VESPER_RUST_TARGET_DIR="$${CARGO_TARGET_DIR:-}" $(XTASK) rust-changed bins

# Runs xtask from the shared target dir (not $(XTASK)): check-sql's in-process
# `cargo run -p vesper migrate` must build into rust/target like check-rust-sql.
check-rust-sql-changed: ## Run check-rust-sql only when SQL or migrations changed (needs TEST_DATABASE_URL then)
	@CARGO_BUILD_JOBS=$${CARGO_BUILD_JOBS:-2} cargo run -q --manifest-path rust/Cargo.toml -p xtask -- rust-changed sql

gpui-check-changed: ## Build and test GPUI (make -C macos gpui-check) when changed files reach it (VESPER_CHANGED_FILES or git diff)
	@VESPER_RUST_TARGET_DIR="$${CARGO_TARGET_DIR:-}" $(XTASK) rust-changed gpui

build-rust-bins: ## Build debug Rust workspace binaries using the shared mold build cache
	CARGO_BUILD_JOBS=$${CARGO_BUILD_JOBS:-2} cargo build --manifest-path rust/Cargo.toml --bins

build-rust: ## Build release Rust sidecar binaries (vesper-codegraph)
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
.PHONY: mac-dmg mac-dmg-local
mac-app: ## Auto-rebuild VM images if needed, build Vesper.app, and install to /Applications
	@scripts/install-mac-app.sh

mac-dmg: ## Build the macOS viewer DMG (remote control plane; no PostgreSQL, Nix, or VM images required)
	$(MAKE) -C macos dmg

mac-dmg-local: ## Build the macOS DMG with the full local server, PostgreSQL 17, sidecars, and VM kernel
	$(MAKE) -C macos dmg-local

.PHONY: linux-app linux-app-local linux-appimage linux-appimage-local
linux-app: ## Build the Wayland desktop viewer archive (remote control plane; no PostgreSQL or Nix required)
	./scripts/package-linux.sh --client-only

linux-app-local: ## Build the Wayland desktop archive with the full local server, PostgreSQL 17, and sidecars
	./scripts/package-linux.sh

linux-appimage: ## Build the Wayland desktop viewer AppImage (remote control plane; no PostgreSQL or Nix required)
	./scripts/package-linux-appimage.sh --client-only

linux-appimage-local: ## Build the Wayland desktop AppImage with the full local server, PostgreSQL 17, and sidecars
	./scripts/package-linux-appimage.sh
