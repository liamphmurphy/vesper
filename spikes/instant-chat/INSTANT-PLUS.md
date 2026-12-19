# Does inference before Send help?

On 18 December 2026, I ran 128 synthetic chat turns through Vesper using four live harnesses. **Prepare the session when the chat opens. Keep the extra model call experimental.** Both strategies met the 1.5 s target on 12 of 16 new chats with three seconds of lead time. Priming improved median first-word times in that window, but it queued quick sends behind a request that could take several seconds. It also changed the conversation seen by the model.

These are spike results. Normal chat behavior is unchanged. There were 127 valid answers, one failed Local follow-up and four separate abandoned chats. The [raw data and reproduction steps](#raw-data-and-reproduction) include the failure.

## First messages

Median milliseconds from Send to the first readable word, with counts **under 1,500 ms**. The controls use the same fast models and effort as the prepared sessions. Ready opens the session and configures it. Instant+ adds a one-word inference. Each prepared column includes the first run and a repeat.

| Harness | Open on Send | Ready, 3 s lead | Instant+, 3 s lead | Ready, 0.5 s lead | Instant+, 0.5 s lead |
| --- | ---: | ---: | ---: | ---: | ---: |
| Claude Code | 908.5 (2/2) | 668 (4/4) | 597.5 (4/4) | 613 (2/2) | 746.5 (2/2) |
| Codex | 2,823 (0/2) | 1,192 (4/4) | 927.5 (3/4) | 2,236.5 (0/2) | 3,717 (0/2) |
| Antigravity | 2,849 (0/2) | 1,845 (1/4) | 1,608.5 (1/4) | 2,549.5 (0/2) | 3,777 (0/2) |
| Local (Apple) | 3,296 (0/2) | 1,434 (3/4) | 954.5 (4/4) | 1,420 (2/2) | 969.5 (2/2) |
| **Total hits** | **2/8** | **12/16** | **12/16** | **4/8** | **4/8** |

**Codex benefits from a head start.** Ready took 1,087 to 1,199 ms with three seconds of lead time, even though the median session open itself took only 76.5 ms. That suggests more happens after the handshake. The protocol does not establish exactly what. Instant+ won three of the four paired comparisons, but the remaining first word took 1,712 ms. At 500 ms both primed sends queued for roughly two seconds before entering the adapter.

**Apple was the only consistent win for priming.** It won all six paired first turns. The open-on-Send median includes one unusually slow 4,964 ms start and one 1,628 ms start. Apple's bridge creates a new native session and buffers the entire answer on each request. Response length and the extra exchange in history can affect the apparent speedup. A separate native diagnostic below checks this.

## Follow-ups

Median milliseconds and counts **under 750 ms**. Each mode has six scheduled follow-ups per harness. The failed turn counts as a miss and has no latency. Neither preparation strategy increased the total number of hits.

| Harness | Open on Send | Ready | Instant+ |
| --- | ---: | ---: | ---: |
| Claude Code | 540.5 (6/6) | 626.5 (5/6) | 558 (6/6) |
| Codex | 1,044 (2/6) | 920 (1/6) | 846 (1/6) |
| Antigravity | 1,359.5 (0/6) | 1,356 (0/6) | 1,393 (0/6) |
| Local (Apple) | 583.5 (4/6) | 597 (6/6) | 633 (5/6) |
| **Total hits** | **12/24** | **12/24** | **12/24** |

Local failed on the fourth cafe turn in Instant+. Two direct replays through the local harness produced one success and one HTTP 500 from the Apple bridge, which reported that the model's safety guardrails were triggered. That identifies a reproducible failure mode. The original run recorded only a generic turn failure, and the earlier spike also saw a failure without priming. The diagnostic reruns are outside the timing samples.

## Where Antigravity spends the time

Across all 32 measured replies, the median wait from entry to the adapter turn to the first raw ACP answer text was **1,391 ms**. The adapter forwarded that chunk within 0–1 ms. The first complete word in Vesper's event stream followed the same word in the raw protocol by **0–1 ms**. The CLI delivered a median of two text chunks, spanning 86.5 ms from first to last. Only one turn exposed a thought chunk. This locates most of the delay before answer text reaches Vesper. The trace cannot separate provider generation, network time, hidden reasoning and buffering inside the CLI.

Session opening took a median 776 ms across the 13 preparations including abandonment. Selecting the model and effort added 11 ms. At three seconds of lead time the first-answer median cached input rose from zero to 15,419 tokens after priming. The four Ready observations were 1,778 / 1,418 / 2,158 / 1,912 ms. Instant+ gave 1,404 / 1,569 / 1,648 / 2,426 ms in the same order. More cache reads did not reliably translate to faster answers.

## Wasted inference

Each harness made six preparatory requests in the timing trials and one in the abandonment trial. The table shows median time from opening to fully primed, then **actual usage for the single abandoned chat**. No user question followed. The prompts are tiny, but the harnesses supply substantial additional input.

| Harness | Median ready time | Abandoned input | Of which cached | Output | Reported cost |
| --- | ---: | ---: | ---: | ---: | --- |
| Claude Code | 762 ms | 2,499 | 2,135 | 4 | $0.00009595 |
| Codex | 2,420 ms | 9,867 | 0 | 5 | unavailable |
| Antigravity | 2,105 ms | 17,613 | 0 | 24 | unavailable |
| Local (Apple) | 558 ms | unavailable | unavailable | unavailable | $0 provider charge |

Claude's estimate would be about $0.096 per thousand identical abandonments. Codex and Antigravity reported usage without prices for these models. Subscription quota, cache discounts, energy and memory cost may differ. Do not treat missing USD fields as zero or extrapolate a real abandonment rate from these scripted closes.

## Apple framework diagnostic

[Eight separate calls](plus/apple.csv) on the same Mac used [LanguageModelSession.streamResponse](apple.swift) directly, with a fresh session, the same two opening questions, 500 ms of lead time and alternating order. Native `prewarm()` sends no synthetic question. It gave a median 868.5 ms to the first word versus 860 ms without it, four trials each. All eight included the expected name. The first word arrived a median 172.5 ms before the last snapshot. The device had already run the earlier trials.

This diagnostic bypasses Vesper and its bridge. It suggests testing real streaming through the Apple bridge before adding any hidden exchange. The observed first-word advantage of Instant+ could be sensitive to the change in history. It does not prove that model loading was the cause.

## Decision

Carry the session-open experiment forward with an idle timeout, bounded residency, a clean fallback and no speculative inference by default. The extra call is a poor fit for quick sends and leaves a hidden exchange behind. Before production use, validate first painted text on the Mac, realistic personas, tools and VMs, provider consent and quota, cancellation while warming, session invalidation, redaction and transcript handling. No production path, routing default or UI was switched by this follow-up.

## How the comparison works

A fresh temporary chat, workspace and CLI process start each conversation. The [ignored live test](../../rust/bins/vesper/src/golden_spine_tests/instant.rs) uses the same real Vesper service, dispatcher, compiler, Node Link loopback and event hub as the [original spike](README.md). The original one-shot and streaming controls were matched to each other. This round uses the faster Instant settings throughout. This round holds the fast model, requested effort, persistent transport, questions and tool policy constant within each harness.

| Harness | CLI | Selected model | Effort |
| --- | --- | --- | --- |
| Claude Code | 2.1.311 | haiku | low |
| Codex | 0.177.4 | gpt-6-luna | low |
| Antigravity | 1.6.1 | gemini-4-hydrogen | low |
| Local | standalone Apple Foundation Models bridge | apple-foundation-default | unconfigured |

The test uses the cafe and bookshop prompts from the original spike, with no Vesper persona, repository, attachments, tools, title generation or previous conversations. The CLIs still supply their own context. No draft text is sent ahead of submission. Each mode reuses the same session across follow-ups.

* **Open on Send** (`stream`) starts the CLI and opens the session inside the first timed turn. This is cold for the process. Device and provider caches can be warm.
* **Ready** (`ready`) starts on chat open, with an empty prompt. Claude and Local get their model at launch, Codex at thread creation and Antigravity through ACP configuration. Codex effort goes on the actual turn. Ready sends no explicit inference request.
* **Instant+** (`plus`) adds one real request in that session, “Reply with only the word OK.” It has no Vesper event callbacks or database turn. It **does** add a user and assistant exchange to the harness history. A speedup could reflect cache reuse, a warm connection or the extra context. The trial cannot isolate the effect of caching from other session state.
* **Abandon** (`abandon`) performs the same preparation, then closes without a chat submission. This measures one wasted completed request per harness. It does not estimate a real abandonment rate.

The Send timer runs concurrently with preparation. An early Send can queue behind preparation, and that wait counts. Timing starts immediately before posting to the service. It stops at the first alphanumeric word with a whitespace boundary in the server's live `chat.delta` stream. Thoughts, activity and empty events do not count. A valid turn must include the expected name or numeric answer, call no tools and match the stored reply after trimming the concatenated stream. This checks recall and reconciliation, with limited coverage of answer quality.

These live trials run serially on a single Apple Silicon Mac. They exclude VM startup, normal project instructions, client transport, rendering and real typing. The typing intervals and abandonment are simulated. Repeated questions, uncontrolled caches, time of day, provider load, idle time and answer length can all affect these small samples.

## Raw data and reproduction

* [Main](plus/main.csv) contains two four-turn conversations per mode and harness. [Repeat](plus/repeat.csv) adds two first-turn observations for each prepared mode with the order reversed. [Quick](plus/quick.csv) has two first turns per prepared mode at 500 ms. [Abandon](plus/abandon.csv) has no user turns. Trial order is in [plus.py](plus.py).
* All offsets are milliseconds. On the first row, `lead_ms` is the simulated typing interval, `open_ms`, `config_ms` and `prime_ms` are phase durations, and `ready_ms` is elapsed time from chat open. Other times are relative to Send. `call_ms` is entry to the adapter turn. `acp_*` times come from [raw protocol callbacks](../../rust/bins/vesper/src/golden_spine_tests/instant/probe.rs) before the adapter parses each line. `delta_ms` is the first nonempty adapter text callback. `word_ms` is the primary result. `saved_ms` includes polling for settlement.
* Input includes cached tokens. Usage and cost fields with a `prime_` prefix belong to preparation only. Blank values mean unavailable or inapplicable. Local reports no token usage. Times are integer milliseconds, so a recorded zero may represent a sub-millisecond interval. Sample files contain no transcripts, credentials or session IDs.

Recompute the tables and validate the sample matrix offline from the repository root.

```sh
python3 -B spikes/instant-chat/summarize.py
```

The live command below uses real CLI logins and model quota. It requires the model IDs above, Apple Intelligence enabled, the macOS Swift toolchain and `TEST_DATABASE_URL` pointing at a disposable Postgres server with database creation rights and pg_trgm. It builds the test and standalone bridge, generates a temporary loopback token and writes to a new output directory. The installed app and its database are not used.

```sh
spikes/instant-chat/run-plus.sh /tmp/instant-plus-new
```

## Verification

The Mac passed all 20 Golden Spine tests against disposable Postgres, 220 harness tests, formatting checks and `make lint-vendor-agnostic`. Two launcher parity tests require Linux signal data from `/proc/self/status`. All 222 harness tests passed in Linux, including those two. The Claude tool-free session fixture now expects the partial-message flag added in the original spike. The test for advance configuration covers rejection, retry without sending a prompt and reuse of accepted options.

The live matrix used the Python runner and a temporary standalone bridge. The packaged shell setup was smoke-tested with a Local chat. The Apple diagnostic ran separately. No full application, VM or desktop UI test was performed.
