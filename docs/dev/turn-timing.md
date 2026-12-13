# Turn timing

Where a chat turn's wait goes, from the person pressing send to the first text.

## Where turns run

A turn is leased by the control plane to a Node Link node and run by a
`TurnExecutor` there (`MicroVmNodeTurnExecutor` in `rust/bins/vesper` for the
microVM backend, `ProcessTurnExecutor` in `vesper-node` for process/bwrap
nodes). Each turn starts a fresh, one-shot harness process.

`Runner::turn` in `vesper-runner` (and with it `warm_session.rs`, which parks a
harness process between turns) is the retired in-process engine. Only tests
drive it now, so **there is no warm harness reuse on the Node Link path**.
Anything that wants a warm first turn has to be built into the node executors.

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
are `null`. `warm_session` is always `false` and `executor` is `"node"`; the
other fields (`turn`, `harness`, `model`, `effort`, `resume`) match what the
retired runner reported, so older queries still work.

Time from send to first text is `queue_wait_ms + setup_ms + first_text_ms`.
Both clocks involved are single-sided: the control plane's difference of two
database timestamps, and the node's own monotonic durations, so skew between
the machines doesn't enter.

```sql
SELECT payload->>'harness' AS harness,
       percentile_cont(0.5) WITHIN GROUP (ORDER BY (payload->>'queue_wait_ms')::bigint) AS queue_p50,
       percentile_cont(0.5) WITHIN GROUP (ORDER BY (payload->>'workspace_ms')::bigint)  AS workspace_p50,
       percentile_cont(0.5) WITHIN GROUP (ORDER BY (payload->>'spawn_ms')::bigint)      AS spawn_p50,
       percentile_cont(0.5) WITHIN GROUP (ORDER BY (payload->>'first_text_ms')::bigint) AS first_text_p50
FROM run_events
WHERE payload->>'state' = 'turn_timing' AND payload->>'executor' = 'node'
GROUP BY 1;
```
