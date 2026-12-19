# Instant chat on Node Link

For the implementation, rollout setting and measurement plan, see
[Turn timing](../../docs/dev/turn-timing.md). The original experiments below
measure a separate test executor. Their results predate production integration.

## Original experiment handoff

The goal is to make ordinary Vesper conversations feel immediate while keeping the selected harness, conversation history and ability to do agent work. During the original experiments, normal chats started a fresh harness per turn. The benchmark used a separate Node Link executor.

## Start in a new Vesper chat

Select `liamphmurphy/vesper` and branch `spike/instant-plus`. This prompt carries the work forward without the original chat.

> Resume the Instant chat latency work on `spike/instant-plus`. Read `spikes/instant-chat/HANDOFF.md` and the two linked reports. Verify the saved results offline. Trace how to reuse a persistent session safely on the current Node Link path and propose the first production change with a measurement plan. Keep unsent drafts private and speculative inference off by default. Preserve the spike as a benchmark.

In a fresh checkout on another branch, fetch the spike and switch to it. Skip the switch if Vesper already checked it out. Use a clean workspace so existing changes stay separate.

```sh
git fetch origin refs/heads/spike/instant-plus:refs/remotes/origin/spike/instant-plus
git switch --track origin/spike/instant-plus
```

From the repository root, verify the saved results on Linux or macOS with Python 3. This needs no server, database, credentials or model calls.

```sh
git log -1 --oneline
python3 -B spikes/instant-chat/summarize.py
```

The branch contains the [original experiment](README.md) through `0e31a332` and the [Instant+ report](INSTANT-PLUS.md) through `05e8eec9`, including the raw CSVs and runners. The earlier local branch names are unnecessary. Recreate a production work branch from this history if proceeding, and compare against the latest `origin/main` before integration.

## What to retain

* The first experiment met the 3 s follow-up ceiling on 22/24 attempts with persistent streaming and the 1.5 s ceiling on 21/24 using the fast profile. Keep the [Claude partial-text change](../../rust/crates/vesper-harness/src/claude/mod.rs) and the [shared fix for duplicate completion text](../../rust/crates/vesper-node/src/turn_common.rs) in view when porting the work.
* The second experiment held each model and effort fixed. With three seconds to prepare, both `ready` and `plus` hit the stricter targets on 12/16 first messages under 1.5 s and 12/24 follow-ups under 750 ms. At 500 ms of lead time each hit 4/8 first messages. These are the aggregate checks to look for in the summary.
* Prefer `ready` as the next prototype. It opens and configures the session with an empty prompt. `plus` sends an extra request for “OK” that consumes quota, changes harness history and can delay a quick Send. No draft content belongs in either path.
* Antigravity's readable word reached the event hub within 0–1 ms of the raw ACP word across 32 replies. The remaining wait precedes Vesper's parser. Apple's bridge buffers the answer. Its native streaming diagnostic is separate from the Vesper timings. Local one-shot recall remains unreliable, and one Local follow-up failed during Instant+.

## Rerun only when new measurements are needed

The benchmarks run where the test binary and CLIs execute. Changing the Vesper control plane to GKE does not transfer Mac logins, local models or warm processes. Use a disposable Postgres instance with `pg_trgm` and database creation rights for `TEST_DATABASE_URL`. Keep the deployed Vesper database and production secrets out of the test. Live trials use the runner's logged-in CLIs and consume quota.

**Linux or Mac, one provider.** With Rust, the test database and an authenticated CLI on the runner, this example sends one fixed cafe question after three seconds of preparation. Check the model is still available. Use `SPIKE_TURNS=4` for recall and reconciliation checks. Compare `stream`, `ready` and `plus` on the same model and effort. Use `SPIKE_LEAD_MS=500` for a quick Send.

```sh
SPIKE_HARNESS=codex SPIKE_MODEL=gpt-6-luna SPIKE_EFFORT=low \
  SPIKE_MODE=ready SPIKE_LEAD_MS=3000 SPIKE_CASES=cafe SPIKE_TURNS=1 \
  cargo test --locked --manifest-path rust/Cargo.toml -p vesper --bin vesper \
  golden_spine_tests::instant::instant_live -- --ignored --exact --nocapture
```

**Full comparison on an Apple Silicon Mac.** Use the [prerequisites and live command](INSTANT-PLUS.md#raw-data-and-reproduction) with a fresh output directory. The [runner](run-plus.sh) builds the standalone Apple bridge. The complete comparison schedules 128 chat turns, 28 preparatory requests including four abandonments, and eight direct Apple trials. Preserve the checked-in data for comparison.

## First production questions

1. **Which node owns the session?** Start with [turn timing](../../docs/dev/turn-timing.md), the [dispatcher](../../rust/bins/vesper/src/workers.rs) and [Node Link](../../rust/crates/vesper-node/src/link.rs). The test always uses the same loopback node. A GKE-backed chat can be assigned to another runner. Define how a warm session is found, expires or falls back to a safe resume if a node disappears. Keep chat, workspace, identity, permissions, model, tools and sandbox boundaries intact.
2. **Can the same session path serve both executors?** Use the [session interfaces](../../rust/crates/vesper-harness/src/session/mod.rs) and shared output handling for the [process executor](../../rust/crates/vesper-node/src/executor.rs) and [microVM executor](../../rust/bins/vesper/src/subcommands.rs). The [trial executor](../../rust/bins/vesper/src/golden_spine_tests/instant.rs) forwards synthetic text directly. Never wire it into real chats. Preserve policy checks, redaction across chunk boundaries, transcripts, usage, cancellation and exactly-once delivery. Never replay a partially executed action.
3. **What does the person see?** The spike measures Send to the first readable word at the server event hub. Measure first painted text separately with representative context, tools, VM startup and the actual network to GKE. Compare first messages and follow-ups across all four harnesses, including short lead times, node loss and recovery. Report errors and tail latency alongside medians. Follow [AGENTS.md](../../AGENTS.md) for the Golden Spine and compatibility checks.
