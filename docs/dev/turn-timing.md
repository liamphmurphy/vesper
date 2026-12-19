# Turn timing

Where a chat turn's wait goes, from the person pressing send to the first text.

## Where turns run

A turn is leased by the control plane to a Node Link node and run by a
`TurnExecutor` there (`MicroVmNodeTurnExecutor` in `rust/bins/vesper` for the
microVM backend, `ProcessTurnExecutor` in `vesper-node` for process/bwrap
nodes). By default each turn starts a fresh harness process.

## Instant chat on Node Link

Set `VESPER_INSTANT_CHAT=1` on the control plane (`vesper serve` or
`vesper app`) to enable session reuse for ordinary chat messages. Update
the runner too. Older nodes ignore the hint. Remove the setting and restart
the control plane to return to one-shot invocations.

The first Send creates the run, selects the node, resolves permissions and
prepares its workspace. The node opens an empty session, applies model
settings and sends the submitted message once. There is no draft transport,
pre-Send inference or automatic switch of model or effort. The benchmark's
three seconds of lead time are absent here.

* The scheduler's existing sticky placement brings follow-ups to the same
  node when available. Each executor keeps up to eight idle sessions for
  two minutes. Only the next sequence on the same run with the expected
  session ID can check one out. A change to the workspace, rules, model,
  effort, policy, tools, environment or credential grant forces a cold open.
* The compiler can reuse a run bearer for up to 15 minutes on one assignment.
  It checks the grant in Postgres before each reuse. The bounded in-memory
  cache holds at most 512 grants and zeroizes evicted values. A restart,
  node change, identity change or revocation requires a fresh grant. The
  ordinary token expiration and tool-policy endpoint still apply.
* Attachments, checkpoint hydration, contained sandboxes, subagents and
  non-chat jobs use the existing path. The microVM executor also keeps
  repository and extra-network launches on that path. A process with a
  reference to the turn's private scratch directory cannot be parked.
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

## The `turn_timing` event

Each main turn stores one `lifecycle` run event with `state = "turn_timing"`.
Subagent jobs don't emit it. The node measures its own stages and the control
plane adds the part only it can see when it stores the event
(`persist_turn_run_events` in `vesper-http`).

| Field | Measured by | Meaning |
|---|---|---|
| `queue_wait_ms` | control plane | turn created → a node claimed it (`run_turns.started_at` → `process_started_at`): run promotion and scheduling |
| `workspace_ms` | node | node received the turn → workspace (and VM) ready, including Nix packages and repository setup |
| `prepare_ms` | node | workspace ready → about to start the harness (credentials, test environment, sidecars) |
| `spawn_ms` | node | starting the harness process |
| `setup_ms` | node | node received the turn → harness running (`workspace_ms + prepare_ms + spawn_ms`) |
| `first_text_ms` | node | harness running → first text (includes the model's own time to first token) |
| `harness_ms` | node | harness running → turn ended |
| `node_total_ms` | node | node received the turn → turn ended |
| `total_ms` | control plane | `queue_wait_ms + node_total_ms` |

Stages a turn never reached (a failure while preparing, a turn with no text)
are `null`. `session_mode` distinguishes `one_shot`, `opened`, `reused` and
`fallback`, plus `setup_timeout` if setup uses the whole turn budget.
Only `reused` sets `warm_session` to true. `resume` independently indicates
that the server supplied a session ID. For sessions, `spawn_ms`
includes checkout or handshake and model configuration.

Time from send to first text is `queue_wait_ms + setup_ms + first_text_ms`.
Both clocks involved are single-sided: the control plane's difference of two
database timestamps, and the node's own monotonic durations, so skew between
the machines doesn't enter.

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

Compare matched prompts on the same node, model and effort, with and without
the setting. Include expired sessions and a lost node. Count cancellations and
failures from the turn records too, since early failures may have no timing
event. Measure first readable text at the hub and the client's first paint
separately. Node timings omit event transport, network transit and rendering.
See the [original measurements](../../spikes/instant-chat/README.md).
