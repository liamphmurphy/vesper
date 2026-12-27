# Cross-harness auto approval mode

This document specifies Vesper's third host approval mode — **`auto`** — for
`host` and `contained` chat turns across all four registered harnesses
(`claude-code`, `codex`, `antigravity`, and `local`).

## Motivation

`host` and `contained` chat turns previously offered only two approval modes:

- `prompt`: every non-read tool call waits for the person's approval card.
- `yolo`: every tool call (except `sudo`) runs without asking.

`auto` sits between them inside Vesper's server-side `ToolPolicyService` so
every registered harness gets identical deterministic guardrails, classifier
review, audit trail, and fail-closed fallback UI.

## Ratified Design Decisions

1. **Default classifier preference:** `harness_fast_first` (uses the chat's
   harness fast tier over Node Link Path B first, falling back to a workspace
   local model over Path A when needed; `local_only` chats and the `local`
   harness strictly use Path A).
2. **In-project edits in Stage 1:** Verified in-project `Edit`/`Write` calls
   (excluding sensitive credential/persistence/hook paths) fast-allow in
   Stage 1 on both `contained` and `host`.
3. **`HostCommandKind::Install`:** Remains hard-escalated to a human approval
   card in `auto` mode.
4. **`contained` default mode:** Remains `prompt` while `auto` rolls out.

## Three-Stage Pipeline (`ToolPolicyService::check_tool_with_run`)

When `is_host_class(isolation)` and `host_approval_mode == "auto"` (read live
from `chat_sessions.host_approval_mode`, falling back to the run spec):

### Stage 1 — Deterministic Gate (0 ms)

- **Hard-escalate immediately** (no model call, falls through to
  `wait_live_tool_approval` with `classifier_verdict = "deterministic"`):
  - `HostCommandKind::Sudo` (always asks; never run by the harness).
  - `HostCommandKind::Install` (software that outlives the chat).
  - Commands or tool inputs exceeding `8_000` characters (blocks truncation
    smuggling).
  - Touches sensitive credential, key, persistence, hook, or secret paths
    (`~/.ssh`, `~/.aws`, `~/.gnupg`, `~/.kube`, `~/Library/Keychains`,
    `LaunchAgents`/`LaunchDaemons`, shell RC files, `.git/hooks`,
    `.vesper-run/`, `.env*`, etc.) — even on shell reads.
  - Opaque or partial write payloads (e.g., missing file path or Codex
    `apply_patch` with `grantRoot` only).
  - `OutsideProject` combined with `DeletesFiles` or `Irreversible`.
  - Per-turn classifier budget exceeded (`> 30` Stage 2 calls in one turn).
- **Fast-allow immediately** (emits `tool_auto_approved` lifecycle event when
  the call would have prompted in `prompt` mode):
  - Pure reads (`repo:read` scopes, or `ReadsOnly` shell commands with no
    `OutsideProject`, no `Network`, and no sensitive paths).
  - Existing chat-scoped `host_tool_allows` (for `HostCommandKind::Ordinary`).
  - Verified in-project file edits (`Edit`/`Write`/`NotebookEdit`/`apply_patch`)
    when `project_dir` is known (and not root or bare home directory), every
    target path resolves inside `project_dir`, and no target touches a
    sensitive path.
  - Exact-match in-turn cache of calls already approved by Stage 2 in this
    turn.

### Stage 2 — Dual-Path Warm Classifier (7 s Hard Timeout, Fail-Closed)

- **Input isolation:** Sends only the trusted user turn prompt, redacted tool
  input (`redact_command_secrets`), and Vesper's deterministic `RiskFlag`s
  inside explicit XML delimiters — never prior tool outputs or web content.
- **Strict JSON output:** `{ "decision": "allow" | "escalate", "reason": "<one line>" }`.
  Anything else (malformed JSON, unknown decision, timeout, disconnect, or
  unavailable backend) fails closed to a human approval card.
- **Path A (Control Plane HTTP):** Calls `localmodel::Client` directly
  in-process against the workspace's `fast` (then `default`) local model. Zero
  runner slots, mandatory under `local_only` and `local` harness.
- **Path B (Node Link Sidecar Lane):** Sends `ServerFrame::ClassifyTool` and
  awaits `ClientFrame::ClassifyToolResult` (`NODE_FEATURE_TOOL_CLASSIFIER`) on
  a dedicated per-node semaphore independent of `slot_limit` so a blocked turn
  can never deadlock against its own classifier call.
- **Per-call clean context (`ClassifierSessionPool`):** Every classifier
  session runs with `no_tools: true`, no MCP servers, an empty scratch working
  directory, and an unconditional deny `check_tool` callback:
  - **Codex:** `thread/start` on a warm `codex app-server`.
  - **Antigravity:** `session/new` on a warm `agy acp --stdio`.
  - **Local:** stateless reset on `vesper local-harness --stdio` (or Path A).
  - **Claude Code:** 0-turn pre-warmed standby process (consumed for one call,
    closed immediately, and replenished in the background).

### Stage 3 — Audit & Fail-Closed Escalation UX

- While Stage 2 runs, Vesper emits a transient `checking_tool` lifecycle event
  so clients show a calm live indicator.
- Before allowing after Stage 2 returns, Vesper re-reads
  `chat_sessions.host_approval_mode` so a mid-turn `auto -> prompt` downgrade
  takes effect immediately.
- On `allow`: records a `tool_auto_approved` lifecycle event surfaced in the
  Work pane inspector (`inspect.rs`) while keeping the thread's Work rail calm.
- On `escalate`, timeout, parse error, or unavailable backend: falls through to
  `wait_live_tool_approval`, storing `classifier_verdict`, `classifier_reason`,
  and `classifier_model` on `approval_requests` so the approval card explains
  why it stopped for the person.
