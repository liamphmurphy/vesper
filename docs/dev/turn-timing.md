# Turn timing

Where a chat turn's wait goes, from the person pressing send to the first text.

## Where turns run

A turn is leased by the control plane to a Node Link node and run by a
`TurnExecutor` there (`MicroVmNodeTurnExecutor` in `rust/bins/vesper` for the
microVM backend, `ProcessTurnExecutor` in `vesper-node` for process/bwrap
nodes).

## Instant chat on Node Link

Ordinary chat messages use the harness session protocol by default. Update
the runner and control plane together. Older nodes ignore unsupported hints.
Set `VESPER_INSTANT_CHAT=0` on the control plane (`vesper serve` or
`vesper app`) and restart to disable preparation and return to one-shot
invocations. An explicit `1` also enables the default.

Opening New Chat or attaching an existing idle chat in GPUI sends a
best-effort `POST /api/v1/chats/prepare` with the chat ID or selection.
For a new chat, GPUI waits 300 ms for picker changes to settle and replaces
the request when the persona, harness, model, effort, temporary status or
repository selection changes. The request never contains a draft, files or
context references. An idle microVM node can start the harness handshake
for an eligible chat without a repository. No turn is queued, no inference runs and the MCP bearer
only permits discovery until an actual Send. A node handles one preparation
at a time. While a handshake runs it remembers only the latest eligible
request and rechecks eligibility before starting it. Real work or a
disconnect cancels both outstanding requests.

Focusing or typing in an existing idle chat's composer asks again, at most
once a minute per chat and never while a turn runs, so a session that
expired while the person read the last reply is reopened before Send. A node
that still has the session parked does nothing.

New reservations are hidden, capped at four per person and expire in two
minutes. Send never waits for the optional request. It checks the current
selection, permissions and assignment again. An expired reservation or
a changed selection can start cold. Automatic model routing waits for
Send. The submitted prompt goes through the ordinary turn path once.

* The scheduler's existing sticky placement brings follow-ups to the same
  node when available. Each executor keeps up to eight idle sessions for
  two minutes, and the three most recently used for up to ten, so a reply
  sent after reading the last one stays warm. A parked microVM session keeps
  its run VM booted at full memory, which is why so few may linger. Only the
  next sequence on the same run with the expected session ID can check one
  out. A change to the workspace, rules, model,
  effort, policy, tools, environment or credential grant forces a cold open.
* The compiler can reuse a run bearer for up to 15 minutes on one assignment.
  It checks the grant in Postgres before each reuse. The bounded in-memory
  cache holds at most 512 grants and zeroizes evicted values. A restart,
  node change, identity change or revocation requires a fresh grant. The
  ordinary token expiration and tool-policy endpoint still apply.
* Repository-backed microVM chats can reuse sessions after Send. Normal
  checkout, credential, sidecar and checkpoint handling still runs.
  Contained processes and processes with turn-scoped scratch credentials
  can stream through the session protocol but are never parked.
  Attachments, checkpoint hydration, extra microVM networks, subagents and
  non-chat jobs keep the one-shot path.
* A missing session on the same node opens with the saved session ID.
  When the scheduler moves the chat to another node, the compiler drops
  that ID and supplies a bounded history of earlier messages. Harnesses
  without native restore also get this history on cold launch.
  Session setup failure may fall back to a one-shot turn.
  Once prompt delivery begins, an error ends the turn without replaying it.
  Disconnect clears idle processes. Node Link retains its existing handling
  of in-flight leases and unacknowledged events.
* Session transcripts store redacted, normalized JSONL events. Raw protocol
  fragments can contain parts of a secret. The output pump holds possible
  secret prefixes until it can safely forward the text.

## Visible streaming in GPUI

For a foreground Send, look for `chat_timing` in desktop stderr. The
monotonic `send_to_first_delta_ms` measures receipt of nonblank text and
`send_to_first_paint_ms` measures the first visible streamed Markdown paint
at the live cursor. Neither includes message content. A turn that settles
without that paint logs `settled_before_live_paint=true` and whether text
arrived. This can include background tabs, offscreen replies, rich blocks
and replies that finish within a frame.

## The `turn_timing` event

Each main turn stores one `lifecycle` run event with `state = "turn_timing"`.
Subagent jobs don't emit it. The node measures its own stages and the control
plane adds the part only it can see when it stores the event
(`persist_turn_run_events` in `vesper-http`).

| Field | Measured by | Meaning |
|---|---|---|
| `queue_wait_ms` | control plane | turn created → a node claimed it (`run_turns.started_at` → `process_started_at`): run promotion and scheduling |
| `workspace_ms` | node | node received the turn → workspace files ready, including any Nix and repository setup. VM acquisition can occur later at process launch |
| `prepare_ms` | node | workspace ready → about to start the harness (credentials, test environment, sidecars) |
| `spawn_ms` | node | harness launch, including session establishment, configuration and any fallback |
| `process_spawn_ms` | node | starting the persistent process and getting its I/O handles, including any VM acquisition and guest setup |
| `open_session_ms` | node | adapter handshake, including initialization and session creation or restore |
| `initialize_ms` | adapter | part of `open_session_ms` spent on initialization, currently the Antigravity ACP initialize exchange |
| `prepare_model_ms` | node | adapter model and effort configuration before the prompt |
| `setup_ms` | node | node received the turn → harness running (`workspace_ms + prepare_ms + spawn_ms`) |
| `first_text_ms` | node | harness running → first text (includes the model's own time to first token) |
| `harness_ms` | node | harness running → turn ended |
| `node_total_ms` | node | node received the turn → turn ended |
| `total_ms` | control plane | `queue_wait_ms + node_total_ms` |

The three persistent launch stages are parts of `spawn_ms` on successful
`opened` and `stream_only` turns. They are absent on cache hits, one-shot
launches, failed opens and older nodes. Do not add them to `setup_ms`.
For Antigravity, subtract `initialize_ms` from `open_session_ms` to estimate
the remaining handshake, including any authentication retry. These stages
cannot isolate VM boot from other guest setup or measure provider latency alone.

Stages a turn never reached (a failure while preparing, a turn with no text)
are `null`. `session_mode` distinguishes `one_shot`, `stream_only`, `opened`,
`prepared`, `reused` and `fallback`, plus `setup_timeout` if setup uses the whole turn budget.
Both `prepared` (opened before Send) and `reused` (follow-up) set `warm_session` to true. `resume` independently indicates
that the server supplied a session ID. For sessions, `spawn_ms`
includes checkout or handshake and model configuration.

The server estimates time from send to first text as
`queue_wait_ms + setup_ms + first_text_ms`. This excludes client requests
before turn creation, delivery between machines and desktop rendering.
On the session path the first text is what the output pump can forward
after redaction. Thinking and tool execution can precede it.
Both clocks involved are single-sided: the control plane's difference of two
database timestamps, and the node's own monotonic durations, so skew between
the machines doesn't enter.

Query recent `turn_timing` events and stage percentiles without touching
Postgres directly via:

- **HTTP API**: `GET /api/v1/metrics/turn-timings` (optional query params:
  `chat_id`, `run_id`, `persona`, `harness`, `model`, `effort`, `session_mode`,
  `node_id`, `first_turn_only`, `since`, `until`, `limit`).
- **MCP tool (every runner backend and harness)**: `list_turn_timings` (same
  filters, callable directly over `/mcp`, inside `run_script`, or via the REST
  Agent API `POST /api/v1/agent/tools/list_turn_timings`).

Both endpoints scope results to the caller's workspace and owned non-temporary
chats/runs. The MCP tool omits `chat_title` on rows from other chats/personas.

```sql
SELECT payload->>'harness' AS harness, payload->>'model' AS model,
       payload->>'effort' AS effort, coalesce(payload->>'session_mode', 'one_shot') AS mode,
       (payload->>'turn')::int = 1 AS first_turn,
       count(*) AS turns, count(*) FILTER (WHERE payload->>'first_text_ms' IS NULL) AS no_text,
       percentile_cont(0.95) WITHIN GROUP (ORDER BY (payload->>'queue_wait_ms')::bigint
           + (payload->>'setup_ms')::bigint + (payload->>'first_text_ms')::bigint) AS first_text_p95_from_send,
       percentile_cont(0.5) WITHIN GROUP (ORDER BY (payload->>'queue_wait_ms')::bigint) AS queue_p50,
       percentile_cont(0.5) WITHIN GROUP (ORDER BY (payload->>'workspace_ms')::bigint)  AS workspace_p50,
       percentile_cont(0.5) WITHIN GROUP (ORDER BY (payload->>'spawn_ms')::bigint)      AS spawn_p50,
       percentile_cont(0.5) WITHIN GROUP (ORDER BY (payload->>'first_text_ms')::bigint) AS first_text_p50
FROM run_events
WHERE payload->>'state' = 'turn_timing' AND payload->>'executor' = 'node'
GROUP BY 1, 2, 3, 4, 5;
```

Compare matched prompts on the same node, model and effort, with the setting
explicitly enabled and disabled. Include expired sessions and a lost node. Count cancellations and
failures from the turn records too, since early failures may have no timing
event. Measure first readable text at the hub and the client's first paint
separately. Node timings omit event transport, network transit and rendering.
See the [original measurements](../../spikes/instant-chat/README.md).
