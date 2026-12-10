# Vesper developer tasks. `make help` lists them.
# Vesper ships as the native macOS app (`make mac-app`); `make dev` runs the API and
# headless design worker on the host against a local Postgres for development.
SHELL := /bin/bash

.PHONY: help signin dev-infra dev-infra-stop stop-dev dev api worker worker-deps runner gen-check test test-server-changed test-worker test-rust test-mac test-mac-changed build-rust-apple build-ios lint lint-server lint-rust check-rust-sql lint-macos lint-worker lint-vendor-agnostic build build-server build-rust build-rust-server reset mac-app mac-golden

help: ## List targets
	@grep -E '^[a-z-]+:.*##' $(MAKEFILE_LIST) | awk -F':.*## ' '{printf "  %-13s %s\n", $$1, $$2}'

dev-infra: ## Start a local Postgres 17 (bundled build, data in .dev/pgdata) on :5432
	@scripts/dev-postgres.sh start

dev-infra-stop: ## Stop the local dev Postgres (data is kept)
	@scripts/dev-postgres.sh stop

API_PORT ?= 8000
WORKER_PORT ?= 3000
# A key in the environment wins over .env.
SECRETS_KEY ?= $(shell sed -n 's/^SECRETS_KEY=//p' .env 2>/dev/null)
export SECRETS_KEY
# Processes the runner runs at once; delegated runs and resumed turns share these slots.
RUNNER_MAX_CONCURRENT ?= 8
export RUNNER_MAX_CONCURRENT API_PORT

signin: ## Print a one-time link that signs a browser in to Vesper (against the dev database)
	WEB_URL=$${WEB_URL:-http://localhost:$(API_PORT)} cargo run --manifest-path rust/Cargo.toml -p vesper --bin vesper -- sign-in-link

stop-dev: ## Kill whatever is listening on the API and design worker ports (left over from an earlier run)
	@for port in $(API_PORT) $(WORKER_PORT); do \
	  pids=$$(lsof -nP -tiTCP:$$port -sTCP:LISTEN 2>/dev/null); \
	  [ -z "$$pids" ] && continue; \
	  for pid in $$pids; do echo "stopping existing process on :$$port — $$(ps -o command= -p $$pid)"; done; \
	  kill $$pids 2>/dev/null; \
	  for i in 1 2 3 4 5 6 7 8 9 10; do lsof -nP -tiTCP:$$port -sTCP:LISTEN >/dev/null 2>&1 || break; sleep 0.3; done; \
	  kill -9 $$(lsof -nP -tiTCP:$$port -sTCP:LISTEN 2>/dev/null) 2>/dev/null || true; \
	done

dev: dev-infra stop-dev ## Local Postgres, Rust API + headless design worker on the host (replaces any process already on those ports)
	@trap 'kill 0' EXIT; \
	  $(MAKE) --no-print-directory api & \
	  $(MAKE) --no-print-directory worker & \
	  wait

api: ## Run the Rust server API
	export PUBLIC_URL=$${PUBLIC_URL:-http://localhost:8000} WEB_URL=$${WEB_URL:-http://localhost:$(API_PORT)} \
	  DESIGN_WORKER_TOKEN=$${DESIGN_WORKER_TOKEN:-vesper-local-design-worker} DESIGN_WORKER_URL=$${DESIGN_WORKER_URL:-http://localhost:$(WORKER_PORT)/internal/designs}; \
	  cargo run --manifest-path rust/Cargo.toml -p vesper --bin vesper -- serve

runner: ## Run a runner on the host (RUNNER_BACKEND=microvm needs the app's kernel and rootfs; =fake needs RUNNER_CLAUDE_BIN/RUNNER_CODEX_BIN)
	RUNNER_MCP_URL=$${RUNNER_MCP_URL:-http://localhost:$(API_PORT)/mcp} \
	  cargo run --manifest-path rust/Cargo.toml -p vesper --bin vesper -- runner

WORKER_DEPS := design-worker/node_modules/.package-lock.json

$(WORKER_DEPS): design-worker/package-lock.json
	cd design-worker && npm ci
	@touch $@

worker-deps: $(WORKER_DEPS) ## Install design-worker dependencies if the lockfile changed

worker: worker-deps ## Run the headless design & PDF worker
	cd design-worker && DESIGN_WORKER_TOKEN=$${DESIGN_WORKER_TOKEN:-vesper-local-design-worker} npm run dev

# Transition compatibility targets: kept solely so base-branch `.vesper/gates.yaml`
# succeeds during the Go-removal PR; can be removed in a follow-up once main uses
# the Rust-only gates config.
gen-check:
	@if [ -d server ]; then \
	  (cd server && go generate ./... && sqlc generate) && \
	  (git diff --exit-code -- server/internal/api server/internal/store || \
	    (echo "generated code is stale: run 'make gen' and commit" && exit 1)); \
	else \
	  echo "Go server removed; Rust checks run via build-rust / lint-rust / test-rust"; \
	fi

test: test-rust test-worker ## Run Rust workspace and design-worker tests

test-server-changed:
	@if [ -d server ]; then \
	  scripts/test-server-changed.sh; \
	else \
	  echo "Go server removed; Rust checks run via build-rust / lint-rust / test-rust"; \
	fi

test-worker: worker-deps ## Typecheck the design worker and run its unit tests
	cd design-worker && npm run typecheck
	cd design-worker && npm test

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
	CARGO_BUILD_JOBS=$${CARGO_BUILD_JOBS:-1} $(RUST_LINK) cargo nextest run --manifest-path rust/Cargo.toml --workspace --no-tests=pass
	CARGO_BUILD_JOBS=$${CARGO_BUILD_JOBS:-1} $(RUST_LINK) cargo test --manifest-path rust/Cargo.toml --workspace --doc
else
	CARGO_BUILD_JOBS=$${CARGO_BUILD_JOBS:-1} $(RUST_LINK) cargo test --manifest-path rust/Cargo.toml --workspace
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

# Transition compatibility target for base-branch `.vesper/gates.yaml` during the Go-removal PR.
lint-server:
	@if [ -d server ]; then \
	  cd server && go vet ./... && \
	  unformatted="$$(gofmt -l cmd internal)" && \
	  if [ -n "$$unformatted" ]; then \
	    echo "Unformatted Go files (run 'gofmt -w cmd internal'):"; \
	    echo "$$unformatted"; \
	    exit 1; \
	  fi; \
	else \
	  echo "Go server removed; Rust checks run via build-rust / lint-rust / test-rust"; \
	fi

lint-macos: ## Check macOS/iOS Swift sources for @main in main.swift and VesperCore Rust-boundary lock
	@bad=""; \
	  for f in $$(find macos ios -path '*/.build' -prune -o -name 'main.swift' -type f -print 2>/dev/null); do \
	    if grep -Eq '^[[:space:]]*@main([^A-Za-z0-9_]|$$)' "$$f"; then bad="$$bad $$f"; fi; \
	  done; \
	  if [ -n "$$bad" ]; then \
	    echo "Error: @main cannot live in a file named main.swift (breaks Xcode 26 / Swift 6.2 swift build). Rename to CLI.swift or App.swift:$$bad" >&2; \
	    exit 1; \
	  fi; \
	  unported=""; \
	  for f in $$(find macos/Sources/VesperCore -name '*Logic.swift' -type f 2>/dev/null | sort); do \
	    if ! grep -Eq '^[[:space:]]*import[[:space:]]+VesperClient([[:space:]]|$$)' "$$f"; then unported="$$unported $$f"; fi; \
	  done; \
	  if [ -n "$$unported" ]; then \
	    echo "Error: *Logic.swift files in macos/Sources/VesperCore must delegate portable logic to rust/vesper-client (import VesperClient):$$unported" >&2; \
	    exit 1; \
	  fi; \
	  if [ -d macos/Sources/VesperCore/API/Generated ]; then \
	    echo "Error: macos/Sources/VesperCore/API/Generated is retired; OpenAPI Swift bindings are generated by rust/vesper-client into git-ignored macos/staged/rust-ffi/API" >&2; \
	    exit 1; \
	  fi; \
	  if [ -f macos/Sources/VesperCore/API/RustBridge.swift ]; then \
	    echo "Error: macos/Sources/VesperCore/API/RustBridge.swift is retired; export typed UniFFI records and functions from rust/vesper-client instead of JSON-over-FFI" >&2; \
	    exit 1; \
	  fi

lint-worker: worker-deps ## Typecheck the design worker
	cd design-worker && npm run typecheck

lint-rust: ## Run cargo fmt --check and clippy on the Rust workspace
	cargo fmt --manifest-path rust/Cargo.toml --all -- --check
	CARGO_BUILD_JOBS=$${CARGO_BUILD_JOBS:-1} $(RUST_LINK) cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets -- -D warnings

check-rust-sql: ## Check every Rust SQL literal against the migrated schema (needs TEST_DATABASE_URL)
	@test -n "$$TEST_DATABASE_URL" || { echo "TEST_DATABASE_URL is not set"; exit 1; }
	@psql=$${PSQL:-psql}; export PGOPTIONS='-c client_min_messages=warning'; \
	db=$$(python3 -c 'import os, urllib.parse as u; p = u.urlsplit(os.environ["TEST_DATABASE_URL"]); print(u.urlunsplit(p._replace(path="/vesper_sqlcheck")))'); \
	$$psql "$$TEST_DATABASE_URL" -qX -c 'DROP DATABASE IF EXISTS vesper_sqlcheck' -c 'CREATE DATABASE vesper_sqlcheck' && \
	{ DATABASE_URL="$$db" cargo run -q --manifest-path rust/Cargo.toml -p vesper -- migrate >/dev/null 2>/tmp/vesper-sqlcheck-migrate.log || { cat /tmp/vesper-sqlcheck-migrate.log; false; }; } && \
	PSQL=$$psql scripts/check-rust-sql.py "$$db"; rc=$$?; \
	$$psql "$$TEST_DATABASE_URL" -qX -c 'DROP DATABASE IF EXISTS vesper_sqlcheck'; exit $$rc

lint-vendor-agnostic: ## Verify new Vesper tooling and features are vendor-agnostic across harnesses
	@scripts/lint-vendor-agnostic.sh

lint: lint-rust lint-macos lint-worker lint-vendor-agnostic ## Run all static lint and formatting checks

# Transition compatibility target for base-branch `.vesper/gates.yaml` during the Go-removal PR.
build-server:
	@if [ -d server ]; then \
	  cd server && go build ./...; \
	else \
	  echo "Go server removed; Rust checks run via build-rust / lint-rust / test-rust"; \
	fi

build-rust: ## Build release Rust sidecar binaries (vesper-sandbox, vesper-codegraph)
	cargo build --manifest-path rust/Cargo.toml --release --bins

build-rust-server: ## Build release Rust server binaries (vesper, fake-harness)
	cargo build --manifest-path rust/Cargo.toml --release -p vesper --bin vesper -p fake-harness --bin fake-harness

build: build-rust-server build-rust worker-deps ## Build Rust server, Rust sidecars, and design-worker
	cd design-worker && npm run build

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
