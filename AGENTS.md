# Vesper: notes for agents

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
    "(mkdir -p .vesper-run/pgbin && cd server && go build -o ../.vesper-run/pgbin/vesper ./cmd/vesper && go build -o ../.vesper-run/pgbin/fake-harness ./cmd/fake-harness)",
    "(cd .vesper-run/pgbin && ln -sf fake-harness claude && ln -sf fake-harness codex && ln -sf fake-harness agy)"
  ],
  "processes": [
    { "name": "api", "dir": "server", "port": 8000,
      "command": "(until curl -sf http://localhost:8000/api/v1/health >/dev/null; do sleep 1; done; exec /workspace/.vesper-run/pgbin/vesper runner) & exec /workspace/.vesper-run/pgbin/vesper serve",
      "env": { "DATABASE_URL": "postgres://vesper:vesper@postgres:5432/vesper?sslmode=disable",
               "BLOB_DIR": "/tmp/blobs", "API_ADDR": "0.0.0.0:8000", "VESPER_NO_SIGNIN": "1",
               "RUNNER_BACKEND": "fake", "RUNNER_MCP_URL": "http://localhost:8000/mcp", "RUNNER_DATA_DIR": "/tmp/runs",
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
- The inner Vesper has a runner (`vesper runner`, fake backend), started in
  the api container once the API is healthy: a process needs a port, and the
  runner listens on none. Its `claude`, `codex` and `agy` are the repository's
  `fake-harness` (it speaks agy only when its name is `agy`), so chats get canned replies through the real MCP path and
  no credentials enter the playground. Change `FAKE_HARNESS_MODE` for other
  scripts (see `server/cmd/fake-harness/main.go`).
- Wrap each setup command in `( … )` so a `cd` stays inside it, and keep each
  process's `dir` one that already exists: Docker creates a missing one as
  root, and nothing can write there afterwards.
- The first start compiles the API, which takes a minute. Call `playground_status` until it's running, and read `log` if it
  failed.

## Headless mode

Vesper ships as the native Swift macOS app in `macos/` (`make mac-app` auto-rebuilds
stale microVM images, builds `Vesper.app`, and installs it to `/Applications/Vesper.app`;
`make test-mac` runs Swift tests; see `docs/dev/native-mac-app.md`). It supervises
`vesper app`: embedded Postgres, a local-directory blob store, microVM runner. Staged
resources live in the git-ignored `macos/staged/` (`scripts/stage-mac-resources.sh`).
Never run `make mac-app` or touch `/Applications/Vesper.app` or the real data
dir from an agent run. CI and the playground run it headless instead:
`vesper serve` (the API, against `DATABASE_URL`) and `vesper runner` with
`RUNNER_BACKEND=fake`, blobs in `BLOB_DIR`. There is no Docker or S3 way to run
it. The dev database for `make dev` is `make dev-infra` (a local Postgres 17
from the app's bundle).

## Export and import (adding tables and buckets)

`vesper export` / `vesper import` (`server/internal/transfer`) move a whole
instance. They read the Postgres catalog and the blob store's buckets (one directory each), so **a new
table or bucket is exported with no code change**. Don't add it to a list.

- To keep a table out (a cache, a session, anything tied to this machine), add
  it to `excluded` in `server/internal/transfer/schema.go` **with the reason**.
  `TestEveryTableIsExportedOrExcluded` fails for a table that is neither.
- Foreign-key cycles are handled by deferring one key; a new cycle needs nothing.
- A migration that rewrites existing rows works on imported data too: import
  loads rows at the archive's schema version, then runs the newer migrations.
- A new bucket needs nothing for export; add it to the `BLOB_BUCKETS` default
  so it's created at startup.
- The transfer tests run on `TEST_DATABASE_URL` alone.

## Running the server tests

Database tests need `TEST_DATABASE_URL` (a Postgres server they may create
databases on); inside a Vesper run or on CI they fail without it rather than
skip.

- The whole server suite (`go test ./...` in `server`) takes several
  minutes; `internal/runner`, `internal/httpapi` and `internal/runs` are
  the slowest packages. While iterating, use `codegraph_blast_radius` (which
  returns ready-to-run `suggested_test_commands`) and run only the affected
  tests/packages—for example `go test ./internal/runner -run 'TestChatAside'`,
  `make test-server-changed`, or `make test-mac-changed`. When active PR
  quality gates cover tests, **do not manually run full suites** (`go test ./...`,
  `make test-server`, `make test-mac`) before `run_pr_gates`—let `run_pr_gates`
  own the pre-PR verification pass (GitHub CI runs the full sharded suite).
  Only run `make test-server` manually when PR gates are off or you explicitly
  need full-repo coverage.
- `testdb.New` clones a database migrated once per test binary, so a new
  migration needs no test changes. Use `testdb.NewUnmigrated` for a test that
  runs migrations itself.
- Runner tests get the fake harness from `setup`, built once per test binary.
  Don't `go build` it in a test.
- A runner test that leaves a turn running (e.g. a held chat) must release it:
  `setup`'s cleanup waits up to 30s for in-flight turns, then fails the test.
- `internal/runner` and `internal/httpapi` tests run in parallel: start a
  new top-level test there with `t.Parallel()`. Leave it out only for a test that changes process-wide state (`t.Setenv`,
  a package-level variable such as `ScriptTimeout`, the working directory);
  Go runs those before the parallel ones.
- Script the fake harness with `e.setenv("FAKE_HARNESS_MODE", "chat")`, not
  `t.Setenv`: it reaches only this test's harness processes (through
  `runner.Fake.Env`), and `t.Setenv` panics in a parallel test.
- CI splits `internal/httpapi` and `internal/runner` into two jobs each by
  test name; `make test-server-shard SHARD=runner-2` runs one part locally.
