# PR Gates v2: findings and design

Status: proposal, not implemented. Written 2026-12-11 against `main` at `cae23bc4`.

This report covers why PR quality gates take long and still let breakage
through, and what to build instead. Every number comes from one of four
sources, all re-checkable with the commands in the appendix:

- Vesper's own database: `run_events` (gate runs) and `push_requests.gate_report`.
- GitHub check runs for pull requests #897 to #946.
- The code at `cae23bc4`.
- Experiments in a coding microVM (8 vCPU, 8 GB, no swap).

## 1. Summary

The gates are not failing because a check is missing. They fail because nothing
depends on them:

1. **Nothing enforces a verdict.** The gate opens a draft pull request seconds
   after it starts, before any verification. Vesper's merge path checks only the
   head SHA, and every one of the last 50 pull requests merged with a non-green
   head. The last three merged with a failed or unfinished gate.
2. **A failed verdict is wrong about half the time.** Of 187 failed verification
   checks in eleven days, at least 89 (48%) were infrastructure: a missing tool,
   a sandbox error, a timeout, an out-of-memory kill. Each one is reported as
   "failed", exactly like a broken test, and can start a remediation turn.
3. **There is no green baseline.** `main` is red today. The macOS CI job did
   not pass once in 50 pull requests. A pull request inherits the breakage of
   the ones before it, so its own result says little.
4. **It is slow because it repeats, not because one run is long.** A passing
   run takes 3.6 minutes at the median. But a branch averages 2.9 runs, and half
   of the runs that do real work fail.
5. **The gate runner ships untested.** The fix for the macOS sandbox (#931)
   introduced a bug that breaks every `mac` command. No test that runs the real
   sandbox executes anywhere.

The design in section 5 follows from those five:

- Make GitHub required checks the one enforcement point, and post the gate
  verdict there as a commit status.
- Give a check four outcomes instead of two, so "could not run" never looks like
  "your code is broken" or like "passed".
- Get `main` and CI green first, then keep them green.
- Cut reruns before cutting seconds: fix the infrastructure causes, make the
  cache work, persist results.
- Test the gate runner on the platform it runs on, and have it probe its own
  capabilities before running anything.

## 2. Evidence

### 2.1 What the gates did, 1 to 11 December

Source: `run_events` rows where `payload.state = 'pr_gates'` and
`payload.phase = 'finished'`. This covers in-turn `run_pr_gates` and push staging.

| Measure | Value |
|---|---|
| Gate runs | 398, across 138 branches |
| Failed runs | 147 (37%) |
| Runs that executed a verification command (some check over 20 s) | 212 |
| Of those, failed | 104 (49%) |
| Passing run, when commands execute | p50 3.6 min, p90 11.4 min, max 25.1 min |
| Failing run, when commands execute | p50 6.4 min, p90 15.2 min, max 28.3 min |
| Gate runs per branch | mean 2.9, p90 5, max 9 |
| Gate time per branch | mean 10.2 min, p90 26.5 min |
| Branches with at least one failed run | 76 of 138 |
| Time spent in runs that failed | 14.0 of 23.6 hours |

Cause of each failed check, classified from its recorded summary line:

| Cause | Failed checks |
|---|---|
| Probable code: make target exited 1 or 2 (Go tests, Swift build) | 49 |
| Infrastructure: command not found (exit 127) | 37 |
| Ambiguous: cargo exit 101 (compile or lint error, or a killed compiler) | 30 |
| Policy: Tier 1 (title length, secrets, clean worktree, diff budget) | 22 |
| Infrastructure: compiler process died under `sccache` or was killed | 12 |
| Code: test failures (nextest exit 100) | 12 |
| Infrastructure: cargo waited on the build-directory lock until the timeout | 12 |
| Infrastructure: timeout while compiling or while tests were passing | 11 |
| Infrastructure: Apple standard library "isn't installed" | 11 |
| Infrastructure: macOS sandbox (permission, Xcode license, profile syntax) | 6 |
| Unknown | 7 |

Infrastructure is 89 of 209 failed checks, and 89 of the 187 that are not policy
checks. The 30 ambiguous ones are the classification problem in miniature:
cargo exits 101 for a type error and for an out-of-memory kill, and the report
keeps only the last output line.

At push staging (`push_requests`, since 1 December): 109 pushes went out with a
passed report, 14 were pushed with a failed report, and 17 with gates skipped on
request. Six reports are still in state `running`, so those runs never reached
a verdict.

### 2.2 What CI did, #897 to #946

| Job | Passed | Failed | Cancelled |
|---|---|---|---|
| `rust workspace (fmt, clippy, test)` | 10 | 35 | 5 |
| `macos app tests` | 0 | 8 | 42 |
| Whole pull request green | 0 of 50 | | |

- **The macOS job cannot finish.** All but one of the cancelled runs I timed
  ended 30 minutes and 20 seconds after starting, which is the job's
  `timeout-minutes: 30`. In #946's run the three Apple release builds of
  `vesper-client` took 6m50s, 7m17s and 9m28s, so 23.5 of the 30 minutes were
  gone before Swift started.
- **When it reaches Swift, the compiler crashes.** #937, #941, #942 and #944
  all failed in `swift-frontend` during IR generation for
  `macos/Sources/Vesper/Native/Designs/DesignEditorScreen.swift`. #937 changed
  only a Dockerfile.
- **Red is inherited.** #939 broke the test build (`E0046`, a test fake missing
  `open_branch`). #940 and #943 failed CI with that identical error until #941
  fixed it.
- **`main` is red now.** `cargo clippy -p vesper --all-targets -- -D warnings`
  at `cae23bc4` fails on `rust/bins/vesper/src/worktree_sync_cmd.rs:152`, the
  error #946's CI reported.

### 2.3 Three merges, minute by minute

Times are UTC on 11 December, from `run_events` and the merge commits.

| PR | Gate started | Draft PR opened | Gate verdict | Merged |
|---|---|---|---|---|
| #944 | 03:38:20 | 03:38:27 | Failed at 04:06:38, after 28 min | 04:18:47 |
| #945 | 03:49:29 | 03:49:39 | Failed at 04:16:37, after 27 min | 04:18:18 |
| #946 | 04:06:11 | 04:06:20 | None yet; a later run failed at 04:49:52 | 04:18:31 |

- #944 and #945 failed on `make build-rust-server` exiting 101 after 12 to 13
  minutes while clippy passed on the same commit, and on the test command being
  killed mid-run (#945's last line was test 2232 of 3444 passing). Both look
  like false reds. #945 also had a real one: a 73-character title.
- #946's verdict was a true red. The lint check failed on the commit that
  carries the clippy error now on `main`, 31 minutes after the merge.

The gate was wrong twice and late once, and none of the three verdicts had any
effect on the merge.

### 2.4 Defects reproduced or confirmed in code

| Defect | Where | How confirmed |
|---|---|---|
| Sandbox profile regex `[.-]` aborts every `mac` command | `rust/crates/vesper-runner/src/engine/mac_sandbox.rs:411` | `mac swift --version` fails in 1 s |
| Apple targets installed by `rustup`, sysroot read from the Nix `rustc` | `scripts/build-rust-apple.sh:72-86` | Script installs the targets, then reports them missing |
| Build cache rejects `PROPFIND`, so `sccache` starts read-only | `rust/crates/vesper-runner/src/microvm/cache.rs:1267` | Stub server experiment, below; cache is 0 B |
| `CARGO_INCREMENTAL` never set, so dev builds are uncacheable | Not set anywhere in the repository | `sccache` reports "incremental" as the non-cacheable reason |
| Any command error becomes `failed` | `rust/crates/vesper-runner/src/engine/pr_gates.rs:2893-2917` | Five statuses exist; none means "could not run" |
| Remediation does not look at the cause | `rust/crates/vesper-runner/src/prgates/remediation.rs:26` | Excludes only modified config and storage policy |
| macOS commands pass when the capability is absent | `.vesper/gates.yaml:22-27`, `39-44`, `91-96` | `echo skipping` and exit 0 |
| Every Tier 2 command of this repository lands in one lane | `rust/crates/vesper-runner/src/prgates/config.rs:253-268` | `mac-rust-ffi` matches the Rust test first, so macOS commands queue behind cargo |
| Draft PR opened before Tier 2 | `rust/crates/vesper-runner/src/engine/pr_gates.rs:1934-1952` | `draft_backed_up` events 7 to 10 s after `started` |
| Merge has no CI or gate precondition | `rust/crates/vesper-dev/src/githubpr/ci_merge.rs:185` | Checks the method and the expected head SHA only |
| Verifies the branch tip against its merge-base | `rust/crates/vesper-runner/src/engine/pr_gates.rs:758` | No trial merge anywhere |
| Result caches live in memory | `rust/crates/vesper-runner/src/engine/pr_gates.rs:177`, `240` | Lost when the runner restarts |
| Code-graph hook never set | `rust/crates/vesper-runner/src/engine/runner_lifecycle.rs:569` | Only assignment is `None` |
| `when_changed` lists miss embedded files | `.vesper/gates.yaml:15-19`, `83-88` | `include_str!` of `protocol/rich_blocks_skill.md`, fonts, slide fixtures |
| The real-sandbox test never runs | `rust/crates/vesper-runner/src/engine/mac_sandbox.rs` | It is `cfg(target_os = "macos")`; no CI job runs `cargo test` on macOS |

### 2.5 Measurements in the microVM

Cold builds in a fresh target directory, `sccache` configured as gates have it.

| Command | Jobs | Time | Lowest free memory | Result |
|---|---|---|---|---|
| `cargo clippy -p vesper --all-targets` | 4 | 1m53s | not sampled | Ran to the lint error; no kill |
| `cargo clippy --workspace --all-targets` | 4 | 3m19s | 19 MB | Compiler killed by the kernel (OOM) |
| `cargo clippy --workspace --all-targets` | 2 | 3m49s | 1,180 MB | Completed |
| `cargo nextest run --workspace --no-run` | 2 | 2m59s | 27 MB | Compiler killed by the kernel (OOM) |
| `cargo clippy --workspace --all-targets`, warm, nothing changed | 2 | 1 s | 3,523 MB | Completed |

- One compiler process on `vesper-client` (176,291 lines in one crate) held
  3.1 GB during clippy and 5.0 GB during the test build. The kernel log shows
  it being killed in both.
- Four jobs are no faster than two for clippy, because that one crate is the
  long pole.
- The one-job cap in the `Makefile` is therefore a real guard, not an
  oversight. In 8 GB, clippy fits at two jobs and the test build does not.
- With a warm target directory and nothing changed, clippy takes one second
  against 3m49s cold. That gap is what a warm workspace is worth.
- `/tmp` in the microVM is a 3.9 GB RAM-backed filesystem. Build output written
  there consumes memory. My first benchmark did exactly that and had to be
  discarded.

What `sccache` asks the cache for, recorded with a logging stub server:

| Stub behaviour | Requests seen | Second build |
|---|---|---|
| `PROPFIND` returns 405 (today's handler) | `GET /.sccache_check`, `PROPFIND /` then nothing but `GET` | 0 hits, 2 write errors |
| `PROPFIND` returns 207 or 404 | `PROPFIND` per directory level, `MKCOL`, `PUT`, `GET` | 1 hit, 0 write errors |

So the handler needs `PROPFIND` with `Depth: 0` and nothing else. Today's
handler already serves `GET`, `HEAD`, `PUT`, `MKCOL` and `DELETE`.

## 3. Root causes

1. **No enforcement point.** A verdict is advice. The draft backup publishes a
   mergeable pull request before the verdict exists.
2. **A two-valued verdict.** "Failed" covers both "the code is wrong" and "the
   gate could not run". "Skipped" covers both "not relevant" and "could not
   check". People learn to ignore both.
3. **No green baseline, and two definitions of green.** `.vesper/gates.yaml`
   and `.github/workflows/ci.yml` are maintained by hand and disagree. CI runs
   `cargo build --bins` and a live-stack test that gates do not. Gates run a
   release build that CI does not. `make check-rust-sql` runs in neither.
4. **Cost comes from reruns and from serial, uncached, memory-bound builds.**
   One lane, one job, three compilations of the workspace in three profiles, an
   empty cache, and results that do not survive a runner restart.
5. **The gate runner has no tests of its own on macOS, no self-check, and
   reaches the user only when the app is rebuilt by hand.**

## 4. Goals

| Goal | Today | Target |
|---|---|---|
| Pull requests merged with a non-green head | 50 of 50 | 0 without a recorded bypass |
| Failed checks caused by infrastructure | 48% of Tier 2 failures | Under 3%, and never reported as "failed" |
| Gate runs per branch | 2.9 | 1.5 or fewer |
| Passing gate run that executes commands, p50 | 3.6 min | 2 min |
| Passing gate run that executes commands, p90 | 11.4 min | 6 min |
| Gate passed but CI failed on the same commit | Not measurable today | Under 2% |
| macOS CI job pass rate on `main` | 0% | Over 95% |

The time targets are estimates until phase 4 has been measured. I am not
promising a figure such as 90 seconds: a cold clippy alone is 3m49s here, and
only a warm workspace gets under that.

Not goals: a new CI provider, self-hosted runners, or new kinds of checks.

## 5. Design

### 5.1 One enforcement point

GitHub is the only place that sees every merge, including ones made in its own
UI. So enforcement lives there.

- Turn on branch protection for `main` with required status checks: the lint
  job, the Rust job, and `vesper/gates`. Add the macOS job once it has passed on
  `main` five times in a row.
- The gate engine posts a commit status named `vesper/gates` on the head SHA:
  `pending` when a run starts, then `success` or `failure`. The draft backup
  already pushes with a token; posting a status needs that token to allow
  commit statuses.
- A person's override posts `success` with the description "overridden: reason".
  The bypass is then visible on GitHub and in the ledger (5.8), instead of being
  a click nobody can count.
- The Workbench merge refuses when CI is failing or pending or the gate status
  is not `success`. GitHub would reject the call anyway.
- When CI on `main` goes red, Vesper marks the repository's baseline as red.
  Gate reports carry that banner, and only a pull request that fixes `main` may
  land until it is green again. This stops the #939, #940, #943 pattern.

Required checks start non-strict: each pull request must be green on its own
head, and `main` is checked after each merge. Merge skew caused one of the 50
failures I traced, against 48% for infrastructure, so strict mode or a batching
queue can wait for data that says it is needed.

### 5.2 One manifest, checked for parity

`.vesper/gates.yaml` moves to a version 2 schema that describes checks rather
than three lists of shell snippets.

```yaml
version: 2
paths:
  docs-only: ["docs/**", "**/*.md"]
checks:
  - id: rust-lint
    run: make lint-rust
    needs: [linux]
    pool: linux-rust
    skip_if_only: [docs-only, swift-only]
    timeout: 15m
    ci_job: rust
  - id: mac-build
    run: mac make -C macos build
    needs: [mac, artifact:rust-ffi]
    pool: mac
    skip_if_only: [docs-only]
    ci_job: macos
  - id: live-stack-e2e
    where: ci
    ci_job: macos
artifacts:
  - id: rust-ffi
    build: scripts/build-rust-apple.sh
    key: scripts/build-rust-apple.sh --print-stamp
    outputs: [macos/staged/rust-ffi]
```

- **`needs` replaces shell `if` blocks.** The engine knows whether `mac` works
  (5.6). A check whose need is unmet is never run and never reported as passed.
- **`skip_if_only` replaces `when_changed`.** Today a check runs only if a
  changed path is on its allowlist, and the allowlists have holes. Inverted, a
  check always runs unless every changed path is in a named set that is known
  to be irrelevant. A new directory then triggers everything by default.
- **`where: ci` declares checks that only CI runs.** The push card can then say
  "deferred to CI: live-stack E2E" instead of saying nothing.
- **A parity script runs in the CI lint job.** It fails when a check's `run`
  line is missing from its `ci_job` in `ci.yml`, or when a CI command has no
  entry in the manifest. This is the smallest thing that stops drift. A generic
  runner that executes the manifest in CI is possible later, but it would have
  to be built before every CI job, which costs more than it saves now.
- A Rust unit test asserts that no `include_str!` or `include_bytes!` target
  falls inside a path set that a Rust check skips.

Editing `.vesper/gates.yaml` flags `config_modified` and waits for human review.
That stays.

### 5.3 A verdict with four outcomes

Per check:

| Outcome | Meaning | Effect |
|---|---|---|
| `pass` | Ran and succeeded | Counts toward `success` |
| `fail` | Ran, and the code is wrong | Blocks; may start a remediation turn |
| `error` | Could not run or could not finish | One automatic retry; never remediation |
| `deferred` | Not run here; a required CI job runs it | Shown on the push card; does not block |

`not_applicable` covers path-based skips and is not shown as a result.

Classification, in order, each rule taken from a cause seen in 2.1:

1. A need failed its probe (5.6): `error`, without running.
2. Exit 126 or 127: `error`, tool missing.
3. Killed by a signal, or the kernel log shows an out-of-memory kill in the
   run's cgroup: `error`. Retry once with one cargo job.
4. Timeout: `error`. A hung test should surface as a named failure instead, so
   nextest gets a per-test `slow-timeout` with `terminate-after`.
5. Known infrastructure text, such as `sandbox-exec:` or "Blocking waiting for
   file lock": `error`.
6. Any other non-zero exit: `fail`.

A report with an `error` and no `fail` is `inconclusive`. The push card says
which capability broke and why, and offers "Retry" and "Proceed, CI decides".
Proceeding is safe because CI is required (5.1), and it is recorded as an
infrastructure bypass, separate from an override of a real failure.

The engine keeps the exit code, the signal, whether a timeout fired, and the
last 4 KB of output per command. Today it keeps the last line.

### 5.4 Verify what will land

- A Tier 1 check, "base is current", fails in under a second when the head does
  not contain the target branch tip. The host supplies the tip, because a
  microVM cannot fetch a private repository mid-turn. The instructions already
  ask agents to merge first; this makes the engine check it.
- CI on `main` after every merge, plus the baseline rule in 5.1, covers the
  rest.

### 5.5 Speed

Ordered by expected effect.

**Stop the reruns.** Half of the runs that do work fail, and half of those
failures are infrastructure. Sections 5.3 and 5.6 remove that. Nothing else on
this list comes close.

**Pools instead of lanes.** A pool is a set of commands that compete for the
same scarce resource.

| Pool | Runs on | Limit |
|---|---|---|
| `light` | Linux microVM | None: `cargo fmt`, shell lints |
| `linux-rust` | Linux microVM | One command at a time; jobs set from memory |
| `mac` | The host sandbox or macOS VM | One per repository (the existing build lock) |

The `mac` pool runs beside `linux-rust` because it is a different machine. That
requires the Apple library build to stop being part of each macOS command,
which the artifact below does.

**Cargo jobs from measured memory, per command.** In 8 GB: two jobs for
clippy, one for builds and tests, because one compiler process on
`vesper-client` peaks at 5.0 GB. `RUNNER_MEMORY_MB` already exists; at 16 GB
four jobs should fit, but I could not test that, and whether the host can spare
16 GB per coding VM is a question for its owner. Compressed swap in the guest
would turn a kill into a slowdown and is worth one experiment.

**Split `vesper-client`.** One 176,291-line crate sets both the memory ceiling
and the wall time: it is why four jobs are no faster than two. Splitting it
along its module prefixes is the structural fix for both. It is its own
project and is listed as a spike, but it is the first spike to run.

**Drop the release build from pull-request gates.** `make build-rust-server` is
a third compilation in a third profile, CI does not run it, and it produced the
false reds on #944 and #945. Clippy with `--all-targets` type-checks the same
code. If link coverage is wanted, `cargo build --bins` in the dev profile reuses
the test build's artifacts.

**Make the cache work.** Add `PROPFIND` with `Depth: 0` to the build cache
handler, returning 207 for an existing path and 404 otherwise. Set
`CARGO_INCREMENTAL=0` for gate commands. A fresh microVM then downloads
compiled dependencies instead of building them. `sccache` does not cache
binaries or proc-macro crates, so the hit rate needs measuring on the real
workspace before I quote a saving.

**The Apple library as an artifact.** `scripts/build-rust-apple.sh` already
computes a stamp of its inputs. Store the staged output under that stamp in the
host cache and restore it in seconds. The three macOS and iOS commands stop
rebuilding it, and they leave the Rust pool.

**Persist results by content.** One table replaces the three in-memory caches:

```sql
CREATE TABLE pr_gate_results (
  repo_key       text NOT NULL,
  check_hash     text NOT NULL,   -- the check definition
  toolchain_hash text NOT NULL,   -- rustc, Xcode, runner build
  tree_hash      text NOT NULL,   -- git tree of the inputs
  outcome        text NOT NULL,
  duration_ms    bigint NOT NULL,
  finished_at    timestamptz NOT NULL,
  PRIMARY KEY (repo_key, check_hash, toolchain_hash, tree_hash)
);
```

A check that passed for this definition, toolchain and tree is not run again,
whichever turn, run or branch asked, and whether or not the runner restarted.
It is a cache tied to one machine, so it goes on the `excluded` list for export.

**Warm workspaces (spike).** Cloning a per-repository disk that already holds a
checkout and a target directory at the last green `main` would turn a cold
build into an incremental one: one second against 3m49s for an unchanged
clippy. It depends on how run disks are created and on file times surviving
the clone, neither of which I verified.

### 5.6 A gate runner that knows whether it works

**Capability probes.** At runner start, and again after a first failure, run:

| Capability | Probe |
|---|---|
| `mac` | `mac /usr/bin/true`, then `mac swift --version` |
| `apple-sysroot` | The `rustc` cargo will use lists the three Apple targets |
| `build-cache` | `PUT`, `PROPFIND` and `GET` round trip; `sccache` is not read-only |
| `toolchain` | `rustc --version` matches `rust-toolchain.toml`; `cargo` is on `PATH` |
| `test-db` | `TEST_DATABASE_URL` accepts a connection |

A check whose need failed returns `error` with the probe's message in under a
second. Today a persona discovers this by running a 15-minute gate into a wall.

**Run the runner's macOS tests.** A CI job on `macos-26` runs
`cargo test -p vesper-runner mac_sandbox` when the sandbox, the macOS guest
code or `rust/bins/vesper-mac` change. The Linux unit test currently asserts
the broken regex string; it should assert behaviour instead.

**A seeded-fault test for the engine.** Using the existing fake backend, feed
the engine a formatting error, a clippy error inside `cfg(test)`, a failing
test, exit 127, exit by signal 9, and a timeout. Assert the outcome class of
each. This is the regression test for 5.3 and runs inside `make test-rust`.

**Runner build in the report.** The runner reaches the user only when the app
is rebuilt. Each report records the runner's build commit, and the push card
warns when `main` has a newer commit that touches gate code.

### 5.7 Draft backup without the bypass

Keep the backup: losing work to a stalled gate is a real cost, and starting CI
early is a gain, because CI and the local gate then run side by side. What
changes is that the backup posts `vesper/gates: pending` as it opens the draft.
With that status required, GitHub will not merge until a verdict or a recorded
override replaces it.

### 5.8 Measurement

The queries in the appendix already produce section 2. Version 2 adds the
outcome class, cause code and runner build to each check, and a weekly card with
failure causes, the infrastructure rate, runs per branch, the gate-pass-CI-fail
rate and the override ledger. Section 4's targets are read from that card.

## 6. Getting CI green

**Step 0: unblock, three small pull requests.**

1. Fix the clippy error at `rust/bins/vesper/src/worktree_sync_cmd.rs:152`.
2. Change the sandbox regex to `[-.]`, and make the test assert that the
   profile loads under `sandbox-exec` on macOS.
3. In `scripts/build-rust-apple.sh`, read the sysroot from, and build with, the
   toolchain `rustup` manages.

**Step 1: make the macOS job able to pass.**

- Build the Apple library in its own job on a Linux runner (the script already
  cross-compiles there), cached under its stamp and handed to the macOS job.
- Split the macOS job into app build and test, iOS build, and live-stack E2E,
  so one timeout does not hide the other two.
- Save caches on failure. `Swatinem/rust-cache` runs with
  `cache-on-failure: false` today, so a red run leaves the next one cold.
- Find the Swift compiler crash. My only lead is unverified: the crash is in a
  thunk for a closure taking a `Double`, and `numField` at line 1284 of
  `DesignEditorScreen.swift` takes `@MainActor @Sendable (Double) -> Void`. The
  file last changed in `3e913835`. Record `swift --version` in the job summary
  so the CI and local compilers can be compared.
- Set timeouts from the new timings.

**Step 2: require the checks** (5.1), the macOS job last.

**Step 3: baseline rule** (5.1).

## 7. Rollout

| Phase | Contents | Done when |
|---|---|---|
| 0. Unblock | The three fixes in section 6 | `main` Rust job green; `mac swift --version` works |
| 1. Enforce | macOS CI restructure; required checks; `vesper/gates` status; merge precondition; draft posts `pending` | No merge with a non-green head for a week |
| 2. Verdict | Four outcomes; classification; capability probes; seeded-fault test; macOS runner test job | Infrastructure share of failures under 3% |
| 3. Manifest | Schema version 2; `needs`; `skip_if_only`; parity script; embedded-file test | Parity script green; no hand-kept allowlists |
| 4. Speed | `PROPFIND` and `CARGO_INCREMENTAL=0`; pools; Apple artifact; persisted results; jobs from memory; release build dropped | Section 4 time targets, measured |
| 5. Spikes | Split `vesper-client`; warm workspaces; guest swap; batching queue if skew shows up | A decision each, with numbers |

Phases 0 and 1 are the ones that change the outcome. A perfect gate that
nothing enforces still merges into a red `main`.

Each phase is several pull requests. Phase 2 and phase 4 touch
`pr_gates.rs`, which is 3,389 lines, so they should land as a sequence of
behaviour-preserving steps, each with the seeded-fault test passing.

## 8. Risks

- **Required checks can stop all merging** if CI is flaky. The macOS job is
  required last, and an admin bypass stays available and recorded.
- **Posting statuses needs a wider token** than pushing does.
- **Content-addressed reuse trusts the toolchain hash.** Anything that changes
  behaviour without changing that hash, such as an environment variable or a
  service version, could reuse a stale pass. Reuse a result only for checks
  marked hermetic, and never reuse a `fail` or an `error`.
- **`skip_if_only` runs checks more often** than `when_changed` did. The cache
  and persisted results are what pay for that, so phase 3 should not ship long
  before phase 4.
- **`sccache` may help less than hoped** on a workspace dominated by one crate.
- **A classifier can misfile a real failure as `error`.** The rules are narrow
  on purpose, CI is still required, and the seeded-fault test pins them.

## 9. Not verified

- Branch protection settings and whether the repository is public. The first
  is inferred from 50 non-green merges.
- Whether GitHub's merge queue is available to this repository.
- Who merged #944 to #946 and from where. The data shows when, not how.
- The cause of the Swift compiler crash, and whether the Swift build is broken
  locally. `mac` does not work in this microVM.
- Why `make build-rust-server` exited 101 on #944 and #945.
- `sccache` hit rates on the real workspace, and builds at 16 GB.
- How run disks are created, which the warm-workspace idea depends on.
- CI results for pushes to `main`. I read pull-request heads only.
- The split between in-turn and staging runs inside the `run_events` figures.

## Appendix: reproducing the numbers

Gate runs, durations and whether commands executed:

```sql
WITH f AS (
  SELECT e.payload->>'status' AS status,
         (e.payload->>'duration_ms')::numeric / 1000 AS secs,
         (SELECT bool_or(coalesce((c->>'duration_ms')::numeric, 0) > 20000)
            FROM jsonb_array_elements(e.payload->'checks') c
           WHERE c->>'tier' = '2') AS ran_tier2
    FROM run_events e
   WHERE e.at >= '2026-12-01'
     AND e.payload->>'state' = 'pr_gates'
     AND e.payload->>'phase' = 'finished')
SELECT status, coalesce(ran_tier2, false) AS ran_tier2, count(*),
       percentile_cont(0.5) WITHIN GROUP (ORDER BY secs) / 60 AS p50_min,
       percentile_cont(0.9) WITHIN GROUP (ORDER BY secs) / 60 AS p90_min
  FROM f GROUP BY 1, 2;
```

Failure causes: the same rows joined to their failed checks, with
`c->>'summary'` matched in this order: `Error 127`; `Blocking waiting for file
lock`; `timed out after` or a last line starting `PASS`, `Compiling` or
`Checking`; `Rust standard library for`; `Operation not permitted`, `Xcode
license` or `sandbox-exec`; `process didn't exit successfully`; `Error 100`;
`Error 101`; `Error 1)` or `Error 2)`.

Timeline of one branch:

```sql
SELECT e.at, e.payload->>'phase', e.payload->>'status',
       e.payload->>'draft_pr_number'
  FROM run_events e
 WHERE e.payload->>'state' = 'pr_gates'
   AND e.payload->>'branch' = 'feat/live-worktree-sync'
 ORDER BY e.at;
```

In a coding microVM:

```sh
mac swift --version                       # sandbox profile
scripts/build-rust-apple.sh               # sysroot
sccache --show-stats                      # after any cargo build
cd rust && cargo clippy -p vesper --all-targets -- -D warnings
dmesg | grep 'Out of memory'              # after a 4-job workspace build
```
