# Vesper: notes for agents

## Harness compatibility

Follow the [harness standard](docs/dev/harness-compatibility.md) for every
user-facing change. Cover all registered harnesses, currently Claude Code,
Codex, Antigravity and Local. Keep behavior shared and provider protocols
in adapters. Use capabilities for differences, preserve user work and give
a clear fallback. Test the affected behavior across the registry, including
failure and recovery. Run `make lint-vendor-agnostic` for relevant changes.
Report coverage, simulated versus live runs and unverified cases in the PR.

## Human Interface Guidelines

Before changing UI, read the [offline guidelines](docs/design-system/hig.html)
and [desktop standard](rust/vesper-gpui/DESIGN.md). Match approved mockups.
Reuse shared components, palette roles, typography and spacing. Preserve
keyboard navigation, focus, drafts and scroll position. Exercise compact and
desktop widths, both appearances, 175% text, high contrast, reduced motion
and error recovery. Run `make lint-gpui` for desktop changes and add GPUI
interaction tests. Include before and after captures with sample data for
meaningful visual changes. Describe deviations and checks still open.
Automated tests complement visual review.

## Chat visuals

Read the Knowledge decision "Decisions/2026-12-22 — Chat visuals: the model decides, phrases only veto"
before touching chat composition, photos or display guidance. Never decide to
show a visual by matching words or regexes in the person's message; phrase lists
may only suppress (opt-outs, privacy). Vesper never searches for images: photos
come from the harness's web search through <Image url>, and Vesper only fetches,
checks and caches them. When a prompt that should get a visual gets none, fix
the standing guidance or a harness capability, and add the real conversation as
a fixture graded on the reply (did it need a visual, and did it get one), per
"Decisions/2026-12-23 — Grade replies, not paraphrases". Don't add a keyword or
a paraphrase list: how one person phrases a request says nothing about the next.

## Chat instructions are layered

Read "Decisions/2026-12-23 — Layered agent instructions: core, conditional,
references" before adding to a chat's prompt. The always-on core says *when* a
feature applies, in a line or two with a pointer; the *how* (procedures,
schemas, catalogs) goes in a reference skill (`assistant_skills`,
`chat_reference_skills`) the harness loads on demand. A section that can't
apply to a turn is left out by turn config, never by the person's message.
Don't restate what MCP tool schemas already carry. Budgets are enforced on
fully rendered prompts per harness by
`rendered_chat_prompts_stay_within_their_budgets` (`vesper-runner`); when it
fails, move how-to into a reference rather than raising the budget.


## Trying Vesper in a playground

To let the person click through a change (UI or API), start a playground with
`start_playground` instead of describing how to run it. Run Vesper in
**no sign-in mode** (`VESPER_NO_SIGNIN=1`). A playground can't do the normal
sign-in: `make signin` needs a shell the person doesn't have, and the
playground gateway keeps the `vesper_session` cookie for the outer Vesper.

```json
{
  "services": [
    { "name": "postgres", "image": "postgres:17-alpine",
      "env": { "POSTGRES_USER": "vesper", "POSTGRES_PASSWORD": "vesper", "POSTGRES_DB": "vesper" },
      "healthcheck": ["CMD-SHELL", "pg_isready -U vesper -d vesper"] }
  ],
  "setup": [
    "(mkdir -p .vesper-run/pgbin && cargo build --manifest-path rust/Cargo.toml -p vesper --bin vesper -p fake-harness --bin fake-harness && cp rust/target/debug/vesper rust/target/debug/fake-harness .vesper-run/pgbin/)",
    "(cd .vesper-run/pgbin && ln -sf fake-harness claude && ln -sf fake-harness codex && ln -sf fake-harness agy)"
  ],
  "processes": [
    { "name": "api", "dir": ".", "port": 8000,
      "command": "exec /workspace/.vesper-run/pgbin/vesper serve",
      "env": { "DATABASE_URL": "postgres://vesper:vesper@postgres:5432/vesper?sslmode=disable",
               "BLOB_DIR": "/tmp/blobs", "API_ADDR": "0.0.0.0:8000", "VESPER_NO_SIGNIN": "1",
               "RUNNER_BACKEND": "fake", "RUNNER_MCP_URL": "http://127.0.0.1:8000/mcp", "RUNNER_DATA_DIR": "/tmp/runs",
               "RUNNER_CLAUDE_BIN": "/workspace/.vesper-run/pgbin/claude", "RUNNER_CODEX_BIN": "/workspace/.vesper-run/pgbin/codex",
               "RUNNER_ANTIGRAVITY_BIN": "/workspace/.vesper-run/pgbin/agy",
               "FAKE_HARNESS_MODE": "chat-read" } }
  ],
  "routes": [
    { "path": "/api", "process": "api" },
    { "path": "/events", "process": "api" },
    { "path": "/mcp", "process": "api" }
  ],
  "openapi": "api/openapi.yaml"
}
```

- Vesper's UI is the native Mac app, so a playground serves the API only:
  the person explores it through the OpenAPI document.
- `VESPER_NO_SIGNIN=1` serves the API as the seeded local user with no
  session. The API refuses to start with it unless `PUBLIC_URL` is a
  loopback address, which the default (`http://localhost:8080`) is. Never set
  it anywhere but a disposable local instance.
- Leave `SECRETS_KEY` unset: secrets are then off, which a throwaway instance
  doesn't need.
- The inner Vesper runs turns itself: with `RUNNER_BACKEND=fake`, `vesper serve`
  enrolls an in-process loopback Node Link runner for the seeded workspace (the
  same one `vesper app` uses), so there is no separate runner process. There is
  no database-backed `vesper runner` any more: it refuses `DATABASE_URL`. Its
  `claude`, `codex` and `agy` are the repository's
  `fake-harness` (it speaks agy only when its name is `agy`), so chats get canned replies through the real MCP path and
  no credentials enter the playground. Change `FAKE_HARNESS_MODE` for other
  scripts (see `rust/bins/fake-harness/src/main.rs`).
- Wrap each setup command in `( … )` so a `cd` stays inside it, and keep each
  process's `dir` one that already exists: Docker creates a missing one as
  root, and nothing can write there afterwards.
- The first start compiles the API, which takes a minute. Call `playground_status` until it's running, and read `log` if it
  failed.

## Headless mode

Vesper ships as a native GPUI macOS app in `rust/vesper-gpui/` with Swift services and packaging in `macos/` (`make mac-app` auto-rebuilds
stale microVM images, builds `Vesper.app`, and installs it to `/Applications/Vesper.app`;
`make test-mac` runs Swift and GPUI tests; see `docs/dev/native-mac-app.md`). Its VesperHost helper supervises
`vesper app`: embedded Postgres, a local-directory blob store, microVM runner. Staged
resources live in the git-ignored `macos/staged/` (`scripts/stage-mac-resources.sh`).
Never run `make mac-app` or touch `/Applications/Vesper.app` or the real data
dir from an agent run. CI and the playground run it headless instead:
`vesper serve` (the API, against `DATABASE_URL`) with `RUNNER_BACKEND=fake`,
which runs turns on its in-process loopback Node Link runner, blobs in
`BLOB_DIR`. There is no Docker or S3 way to run
it. The dev database for `make dev` is `make dev-infra` (a local Postgres 17
from the app's bundle).

## The turn spine (Node Link)

Every chat turn, in `vesper app` and `vesper serve` alike, takes one path:

1. The chat API (`runs::Service`, `vesper-runner-runs`) queues a `run_turns` row.
2. The node dispatcher in `AppWorkers` (`rust/bins/vesper/src/workers.rs`)
   claims it through `store::node_scheduler`, compiles a `PreparedTurnSpec`
   (`TurnCompiler`, `vesper-runner`) and sends `AssignTurn` over Node Link.
3. A `NodeLinkClient` (`rust/crates/vesper-node/src/link.rs`) runs it on a
   `TurnExecutor`: `MicroVmNodeTurnExecutor` (`rust/bins/vesper/src/subcommands.rs`)
   for `vesper app`, `ProcessTurnExecutor` (`vesper-node`) for `vesper serve`'s
   loopback runner, enrolled `vesper runner` nodes and `vesper-tui --local`.
4. Events stream back as `TurnEvents` and the settlement is stored by
   `persist_turn_completion` (`rust/crates/vesper-http-runs/src/routes/runner_nodes.rs`).

Rules for changing it:

- **One copy of each step.** Output handling shared by the executors lives in
  `vesper_node::turn_common`: read harness stdout through `HarnessOutputPump`
  (it redacts each line once, before anything is streamed, stored or uploaded),
  build the redactor with `TurnRedactor::builder()`, and use its
  `harness_usage`, `settled_session_id`, `upload_transcript` and `GitAuthor`.
  Don't re-implement them in an executor.
- **State transitions live in the store.** Every `UPDATE` that sets a run's
  `state` or a turn's `status` is a function in
  `rust/crates/vesper-runner-base/src/store/` (`runner`, `runs`, `chat`,
  `node_scheduler`). `xtask check-run-transitions` (in `make lint-rust`) fails
  on one anywhere else.
- **Run the Golden Spine test** after touching anything above:
  `cargo nextest run --manifest-path rust/Cargo.toml -p vesper golden_spine`
  (needs `TEST_DATABASE_URL`, about a second). It drives real turns through the
  router, the dispatcher and the loopback node with `fake-harness`
  (`rust/bins/vesper/src/golden_spine_tests.rs`). When you fix a spine bug, add
  an assertion there that fails without the fix.
- **Cutovers keep every side effect.** When a change replaces or deletes a path
  (an executor, a runner loop, a worker), list what the old path did as a side
  effect (leases cleared, git excludes written, env vars set, secrets redacted,
  sweeps run, events emitted) and show where the new path does each, in the PR
  body. The missed ones are how the Node Link cutover regressed: a lease left
  on finished turns, rule files no longer excluded, the host sweeps no longer run.

## Rust client core (`rust/vesper-client`)

Portable client logic lives in the Rust crate `rust/vesper-client`
(Knowledge: *Architecture/VesperCore to Rust migration plan*). The Mac app and
the iPhone companion link it as `VesperClientFFI.xcframework` through the
`VesperClient` Swift target, re-exported by `VesperCore` alongside build-time
generated `VesperAPI` (`api/openapi.yaml` + `rust/vesper-client/domain-api-schemas.yaml`).

- **What goes where.** Anything whose inputs are bytes, JSON, SSE events or user
  intents and whose outputs are typed models, ASTs or diffs goes in
  `rust/vesper-client`, and new portable engines start there. AppKit/SwiftUI
  views, WebKit, CoreGraphics drawing and Apple entitlements (Keychain, Touch
  ID, notifications) stay in Swift. The backend server lives in `rust/`
  (`rust/crates/*`, `rust/bins/*`).
- **Coarse FFI only.** Export deep modules behind a few calls (one parse in, one
  tree out). Don't cross FFI per field or per keystroke, and do not re-introduce
  JSON-over-FFI (`RustBridge.swift` is retired and blocked by `make lint-macos`).
- **Proc macros only.** `#[uniffi::export]`, `uniffi::Record`, `uniffi::Enum`;
  no `.udl` files and no hand-written mirror types. Generated bindings
  (`VesperClient` and `VesperAPI`) are build output (git-ignored), never committed.
- **No callbacks under a lock.** Exports are synchronous pure transforms or
  one-way async calls Swift awaits. Never call into Swift (a callback
  interface, a `@MainActor` closure) while holding a Rust lock.
- **Swift adapters stay thin.** Prefer `public typealias` directly onto
  `VesperClient` UniFFI types plus small `extension` helpers (do not use
  `@retroactive` on `VesperClient` or `VesperAPI` types—they share the `macos/`
  Swift package). Name Rust types with a module prefix (`Md*`, `Rb*`, `Sc*`,
  `Ng*`, `Sl*`, `Ds*`, `Sh*`, `Kn*`, `Ke*`, `Kl*`, `Br*`, `En*`, `Pe*`) to avoid
  collisions. Add new domain wire DTOs to `rust/vesper-client/domain-api-schemas.yaml`
  (or `api/openapi.yaml`) rather than hand-writing Swift `Codable` boilerplate.
- **Build.** `scripts/build-rust-apple.sh` (`make build-rust-apple`) builds the
  three Apple static libraries (macOS, iOS, iOS Simulator; arm64) and the
  Swift bindings into `macos/staged/rust-ffi`. Every `swift build`/`swift test`
  entry point (`make -C macos build|test|swift-build|swift-test`, `make test-mac-changed`,
  `make build-ios`, `build-app.sh`) runs it first; it skips in about a second
  when nothing it hashes changed. A bare `swift build` in a fresh checkout fails
  until it has run once.
- **Agent runs.** The macOS VM has no Rust and no network. Cross-compile on
  Linux and hand the result over before any `mac` build or test:
  `scripts/mac-rust-ffi.sh && mac make -C macos swift-build` (or `swift-test`).
  Run it again after changing `rust/vesper-client`. `make -C macos build|test`
  also build GPUI with cargo, so they fail in the `mac` sandbox. GPUI's half is
  `make -C macos gpui-check`; on Linux it needs pkg-config and the fontconfig,
  freetype, xkbcommon, Wayland and X11 dev packages, which the agent image
  doesn't have yet, so CI's `macos` job is what tests GPUI for now.
- **Tests.** `make test-rust` runs `cargo test` (seconds, on Linux) and
  `make lint-rust` runs fmt and clippy. Test parsers against the shared
  fixtures in `protocol/` (`markdown/tests.rs` checks every
  `protocol/markdown` fixture). The Swift suites still cover the FFI path end to
  end: when logic moves to Rust, its unit cases move to cargo tests with it,
  and the Swift tests of the spec's public API stay.

## Export and import (adding tables and buckets)

`vesper export` / `vesper import` (`rust/crates/vesper-dev/src/transfer`) move a whole
instance. They read the Postgres catalog and the blob store's buckets (one directory each), so **a new
table or bucket is exported with no code change**. Don't add it to a list.

- To keep a table out (a cache, a session, anything tied to this machine), add
  it to `excluded` in `rust/crates/vesper-dev/src/transfer` **with the reason**.
  Export/import schema tests fail for a table that is neither.
- Foreign-key cycles are handled by deferring one key; a new cycle needs nothing.
- A migration in `migrations/` that rewrites existing rows works on imported data too: import
  loads rows at the archive's schema version, then runs the newer migrations.
- A new bucket needs nothing for export; add it to the `BLOB_BUCKETS` default
  so it's created at startup.
- The transfer tests run on `TEST_DATABASE_URL` alone.

## Running the server tests

Database tests need `TEST_DATABASE_URL` (a Postgres server they may create
databases on); inside a Vesper run or on CI they fail without it rather than
skip.

- `make test-rust` runs the full Rust test suite and `make lint-rust` runs
  formatting and Clippy checks.
- While iterating on a specific crate, run targeted tests with
  `cargo nextest run --manifest-path rust/Cargo.toml -p <crate>` (with
  `TEST_DATABASE_URL` set for database-backed tests), or use
  `codegraph_blast_radius` for affected test commands. When active PR quality
  gates cover tests, **do not manually run full suites** (`make test-rust`,
  `make test-mac`) before `run_pr_gates`—let `run_pr_gates` own the pre-PR
  verification pass.
