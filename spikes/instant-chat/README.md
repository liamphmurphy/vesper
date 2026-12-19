# Can Vesper answer at conversational speed?

**Resuming in a new Vesper chat?** Start with the [handoff and restart commands](HANDOFF.md). The branch `spike/instant-plus` contains both experiments.

On 18 December 2026, I measured live replies from four harnesses on an Apple Silicon Mac. The result supports continuing work on persistent sessions and an optional Instant profile. First messages still need work. The experiment runs in an explicitly selected test executor. Normal chat does not use it.

[The Instant+ follow-up](INSTANT-PLUS.md) compares preopening, model configuration and a preparatory inference at two typing speeds. It also traces the first raw Antigravity word and measures wasted usage on abandoned chats.

## Results

The following times are **median seconds to a complete first word on follow-ups**. The targets were 1–3 seconds with persistence and 0.5–1.5 seconds with Instant. Faster replies count as hits. Each profile used two four-turn conversations, giving six follow-ups per harness. A failed turn counts as a miss and has no latency sample.

| Harness | One-shot control | Stream on same model | Instant | Instant within 1.5 s |
| --- | ---: | ---: | ---: | ---: |
| Claude Code | 1.22 | 0.73 | 0.55 | 6/6 |
| Codex | 3.39 | 1.57 | 1.14 | 5/6 |
| Antigravity | 4.22 | 2.86 | 1.21 | 4/6 |
| Local (Apple) | Invalid stream | 0.58 (5 replies) | 0.62 | 6/6 |

Streaming on the same model met the 3 second ceiling on 22 of 24 follow-ups. Instant met 1.5 seconds on 21 of 24. The three slower Instant replies took 1.76, 1.94 and 3.01 seconds. These are small exploratory samples. Several trials overlapped with other tests or builds. No tail-latency or reliability guarantee follows from them.

### First message

Each pair gives the cafe and bookshop observations in seconds. Instant starts the process and opens the session with an empty prompt before Send. Adding that preparation back gives the cost when there is no lead time. This is a new chat on a running server. Model caches, operating system caches and device state were uncontrolled.

| Harness | Same model, opened on Send | Instant after preopening | Instant including preopening |
| --- | --- | --- | --- |
| Claude Code | 1.05 / 0.94 | 1.02 / 0.70 | 1.21 / 0.83 |
| Codex | 2.72 / 3.08 | 3.12 / 2.78 | 3.19 / 2.86 |
| Antigravity | 6.49 / 5.68 | 1.94 / 1.41 | 2.89 / 2.27 |
| Local (Apple) | 1.06 / 1.37 | 1.39 / 1.31 | 3.84 / 1.33 |

Only five of eight first messages met 1.5 seconds after preopening, and three of eight including setup. Codex took just 77 and 80 ms to open its sessions. Moving that work earlier cannot explain away its first-message gap.

## What the experiment measures

[The live trial](../../rust/bins/vesper/src/golden_spine_tests/instant.rs) uses a disposable Golden Spine database, service, dispatcher, compiler, Node Link loopback node and server event hub. Its test executor runs the real CLI adapters in temporary directories. Only literal, synthetic questions reach the harness. The cafe and bookshop scenarios check writing, immediate recall, simple arithmetic and recall after an intervening turn. A text match checks the expected name or number. This is a basic correctness check only.

- **One-shot** starts a process per turn, uses the standard parser and output pump and passes the prior session ID when available.
- **Stream** opens a persistent session on the first send and forwards incremental prose through the session callback. It uses the same model and effort as the control. A whole reply is the fallback if no deltas arrive.
- **Instant** preopens the same kind of session and uses the explicitly selected fast model and effort. Local uses the same model throughout. The experiment does not automatically switch providers.

| CLI | Control and Stream | Instant |
| --- | --- | --- |
| Claude Code 2.1.311 | sonnet, medium | haiku, low |
| Codex 0.177.4 | gpt-6.3-astra, medium | gpt-6-luna, low |
| Antigravity 1.6.1 | gemini-4-neon, medium | gemini-4-hydrogen, low |
| Local | apple-foundation-default | apple-foundation-default |

[Raw samples](samples.csv) record the initial comparison. Timing starts immediately before the service accepts a message. It stops on the first SSE chat.delta containing a complete alphanumeric word followed by whitespace, ignoring formatting and empty events. The concatenated stream must equal the stored reply after trimming. The saved time includes polling for settlement. The preopen time is separate. Some adapters deliver whole answers. Apple's bridge calls respond before emitting its SSE body, so all its answers arrived as one chunk.

All three modes use minimal prompts with no title generation, tools, project instructions or attachments. The control therefore isolates process and stream behavior under the same simplified conditions. The trial pins each model at the executor using the test service's synthetic catalog. It does not measure normal persona prompts, automatic routing, VM setup, client HTTP transit or GPUI rendering. This test executor lacks the production checks, redaction and transcript path for arbitrary session callbacks. Keep it restricted to test inputs.

### Failure cases

Both Local controls failed the stream comparison on the first reply. The node forwarded both a partial message and the full completion. A regression test reproduced the duplicate and the shared output pump now sends only the remaining suffix while retaining the full stored event. Local's one-shot CLI accepts a session ID but does not restore history. After correcting delivery, the first response passed and the next failed the name check. There is no comparable one-shot follow-up baseline for Local.

One Local Stream session failed on the fourth cafe prompt and failed there again in a diagnostic rerun. The other scenario and both initial Instant trials finished. The error cause is unresolved. The table retains the original failure. Diagnostic reruns are outside the primary sample.

## Reproduce

Run from the repository root with TEST_DATABASE_URL pointing at a disposable Postgres instance that can create test databases. The ignored test uses the selected CLI's real login and consumes model usage. Each invocation sends up to four synthetic questions. Check the currently available model IDs and effort levels before running.

```sh
SPIKE_HARNESS=claude-code SPIKE_MODEL=haiku SPIKE_EFFORT=low \
  SPIKE_MODE=instant SPIKE_CASES=cafe \
  cargo test --locked --manifest-path rust/Cargo.toml -p vesper --bin vesper \
  golden_spine_tests::instant::instant_live -- --ignored --exact --nocapture
```

Use one-shot, stream or instant for SPIKE_MODE and cafe or books for SPIKE_CASES. Each successful turn prints a SPIKE JSON row. For Local, set SPIKE_HARNESS=local, omit effort, set SPIKE_LOCAL_PORT to the loopback provider port and put the built vesper binary on PATH. The Apple trial used the repository's AppleFoundationBridge and security helper in a standalone process on a temporary port. A test-only wrapper provided the per-launch token to local-harness. Neither the installed app nor its database was used.

## Before enabling normal chats

1. Integrate session reuse with both production executors. Bind a session to its chat, node, workspace, sandbox, model, credentials, tools and policy. Invalidate it on changes, cancellation and expiry. Retain the existing one-shot path when capabilities are unavailable. Never replay a partly executed action.
2. Route streaming through the shared redaction and transcript handling. Exercise secrets split across deltas, rich blocks, tool boundaries, cancellation, reconnect and resuming a lost session.
3. Measure Send to first painted answer on the Mac, including realistic persona context and fresh VMs. Compare the same model with and without preopening before changing routing defaults. Track slow replies and failed turns separately.
