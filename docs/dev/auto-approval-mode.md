# Architecture Spec: Cross-Harness Auto Approval Mode

**Status:** Proposed (2026-12-27)
**Scope:** Host (`host`) and sandboxed host (`contained`) chat turns across all registered harnesses (`claude-code`, `codex`, `antigravity`, `local`).
**Related:**
- [harness-compatibility.md](harness-compatibility.md)
- Knowledge: `Architecture/Per-chat execution backends: opt-in host runner`
- Knowledge: `Architecture/Contained host backend: kernel-sandboxed host turns`
- Knowledge: `Decisions/2026-12-25 — A reply's work lives on a rail in the thread; the Work pane inspects it`
- Knowledge: `Decisions/2026-12-23 — Grade replies, not paraphrases`

---

## 1. Context and Problem

Host (`host`) and sandboxed host (`contained`) chats currently offer a binary `host_approval_mode` ([`execution.rs`](../../rust/crates/vesper-runner-base/src/execution.rs)):

- **`prompt`**: every mutating or shell tool call (outside pure reads and explicit per-chat allowances) blocks on a live human approval card. A routine coding turn can easily trigger 15–40 clicks.
- **`yolo`**: allows all non-`sudo` calls without asking, including installs, out-of-project edits, and irreversible commands.

Neither mode fits everyday supervised host work. Delegating to a single vendor's native auto-approval mode (such as Claude Code's native auto mode) would violate [harness-compatibility.md](harness-compatibility.md): Codex, Antigravity, and Local would get different safety semantics, different audit trails, and no shared escalation UI.

Vesper already intercepts every tool call across all four harnesses in one place: in-process `check_policy` ([`session/mod.rs`](../../rust/crates/vesper-harness/src/session/mod.rs)) calling `POST /api/v1/agent/tool-policy` ([`transport.rs`](../../rust/crates/vesper-mcp/src/transport.rs)) → `ToolPolicyService::check_tool_with_run` ([`policy/tool.rs`](../../rust/crates/vesper-runner-base/src/policy/tool.rs)). Adding a third mode — **`auto`** — directly inside Vesper's policy layer gives every harness identical guardrails, deterministic fast-paths, fail-closed escalation to the existing host approval card, and a unified audit trail.

### Goals

1. **One policy across all four harnesses:** Claude Code, Codex, Antigravity, and Local share the same deterministic rules, classifier prompt/schema, audit events, and escalation card UX.
2. **Low latency, zero slot deadlocks:** ~80–90% of routine tool calls resolve in 0 ms via deterministic checks; remaining calls run through a fast local HTTP model or a warm, tool-less sidecar classifier session that never competes for normal runner turn slots.
3. **Fail closed to a human card, never silent allow or turn failure:** Any classifier uncertainty, timeout, malformed response, opaque harness payload, or offline backend falls through seamlessly to the existing host approval card.
4. **Prompt-injection hardened:** Deterministic invariants always outrank the model; the classifier never sees untrusted tool output, runs in an empty directory with zero tools, and evaluates every call in a clean conversation context.
5. **Respect `local_only` and provider boundaries:** A `local_only` chat never sends a command off-machine; Vesper never silently switches external cloud providers.

### Non-Goals (v1)

- **MicroVM turns:** Ephemeral microVMs with brokered git/secrets (`request_push`, scoped credentials) already isolate host impact and do not use host tool approvals. Optional microVM classifiers (e.g., destructive git or outbound network guards) are a separate follow-up.
- **Replacing `sudo` handling:** `HostCommandKind::Sudo` continues to require the person to run the command in their own Terminal (`I've run it` / `Skip`), identical to `prompt` and `yolo`.
- **Overriding hard policy denials:** `OPTION_NO_TOOLS`, `readonly`, `Mode::Denied`, `WebFetch` allowlists, and `Agent`/`Task`/`schedule` denials remain strictly ahead of approval mode evaluation.
- **Enabling vendor-native auto modes:** Harness adapters keep Vesper as the single policy authority.

---

## 2. Settings, Schema, and Resolution

### 2.1 Approval Mode Values

Extend `host_approval_mode` on `spaces` and `chat_sessions` (originally added in [`00272_execution_backends.sql`](../../migrations/00272_execution_backends.sql)):

| Wire value | Constant (`execution.rs`) | UI label | Behavior on `host` / `contained` |
| --- | --- | --- | --- |
| `prompt` | `APPROVAL_PROMPT` | Ask before changes | Pure reads & chat allowances run; everything else asks. |
| `auto` | `APPROVAL_AUTO` | Auto | Deterministic gate + fast safety classifier; risky/uncertain calls ask. |
| `yolo` | `APPROVAL_YOLO` | Allow all | Everything except `sudo` runs without asking. |

**Normalization invariant:** `normalize_approval_mode` returns `APPROVAL_AUTO` for `"auto"`, `APPROVAL_YOLO` for `"yolo"`, and fails closed to `APPROVAL_PROMPT` for anything empty or unknown.

**Live mid-turn updates:** `ToolPolicyService::check_tool_with_run` already reads `chat_sessions.host_approval_mode` and `host_tool_allows` live on every tool call. Switching a chat between `prompt`, `auto`, and `yolo` takes effect on the very next tool call of an active turn.

### 2.2 Database Migration

New migration (extending `00272_execution_backends.sql` and `00274_approval_explanations.sql`):

1. Replace the `CHECK` constraints on `spaces.host_approval_mode` and `chat_sessions.host_approval_mode` with `IN ('prompt', 'auto', 'yolo')`.
2. Add optional classifier provenance columns to `approval_requests` (so escalated cards show *why* Auto paused without overloading `explanation`):
   - `classifier_verdict text NOT NULL DEFAULT '' CHECK (classifier_verdict IN ('', 'hard_escalated', 'escalated', 'timeout', 'unavailable'))`
   - `classifier_reason text NOT NULL DEFAULT ''`
   - `classifier_model text NOT NULL DEFAULT ''`
3. Add workspace classifier settings on `workspaces` (alongside `subagent_tier_models` in [`store/runner.rs`](../../rust/crates/vesper-runner-base/src/store/runner.rs)):
   - `auto_approval_classifier_policy text NOT NULL DEFAULT 'harness_fast_first' CHECK (auto_approval_classifier_policy IN ('harness_fast_first', 'local_first'))`
   - `auto_approval_classifier_model jsonb NOT NULL DEFAULT '{}'::jsonb` — optional explicit per-harness or local model override (e.g. `{"provider": "local", "model": "qwen2.5-coder:14b"}` or `{"claude-code": "claude-haiku-4-5"}`).

No export/import allowlist changes are needed; `vesper export` / `vesper import` pick up new columns automatically.

### 2.3 OpenAPI Contract (`api/openapi.yaml`)

- `HostApprovalMode`: `enum: [prompt, auto, yolo]`
- `Approval`: add optional `classifier_verdict`, `classifier_reason`, `classifier_model`.
- `ChatExecutionUpdate`, `SpaceUpdate`, `ExecutionBackendProposal`, and `POST /api/v1/chats/{id}/execution-proposals/{proposal_id}` inherit `HostApprovalMode` automatically.
- `WorkspaceRunnerSettings`: expose `auto_approval_classifier_policy` and `auto_approval_classifier_model`.

---

## 3. Three-Stage Evaluation Pipeline

When `on_host` (`is_host_class(spec.option(OPTION_ISOLATION))`) is true and the live `host_approval_mode` resolves to `auto`, `ToolPolicyService::check_tool_with_run` runs a three-stage pipeline **after** all hard denials (`no_tools`, `WebFetch` allowlist, `readonly`, `Mode::Denied`) have passed.

```mermaid
flowchart LR
    Call["Tool call via POST /api/v1/agent/tool-policy"] --> HardDeny["Hard policy checks\n(no_tools, readonly, WebFetch, Mode::Denied)"]
    HardDeny -->|Denied| Deny["ToolDecision::Deny"]
    HardDeny -->|Allowed so far| S1["Stage 1: Deterministic Gate (0 ms)"]

    S1 -->|Pure read / host_tool_allows /\nverified in-project edit| AutoAllow["ToolDecision::Allow\n+ audit run_event"]
    S1 -->|Sudo / Install / Sensitive path /\nOutside+Destructive / Opaque payload| Card["Stage 3: Human Approval Card\n(wait_live_tool_approval)"]
    S1 -->|Ambiguous shell or write| Cache{"In-turn exact\nallow cache?"}

    Cache -->|Hit| AutoAllow
    Cache -->|Miss| S2["Stage 2: Fast Classifier\n(5–8 s hard timeout)"]

    S2 -->|JSON allow| AutoAllow
    S2 -->|JSON escalate / timeout /\nparse error / unavailable| Card
    Card -->|Approved| RunAllow["ToolDecision::Allow"]
    Card -->|Denied / Expired / Sudo| Deny
```

### 3.1 Stage 1 — Deterministic Fast-Path and Hard-Escalation Gate (0 ms)

Stage 1 uses Vesper's existing deterministic parsers — [`shell_scopes`](../../rust/crates/vesper-runner-base/src/policy/shell.rs), [`host_command_kind`](../../rust/crates/vesper-runner-base/src/policy/host_command.rs), [`host_tool_allowed`](../../rust/crates/vesper-runner-base/src/policy/host_command.rs), and [`tool_risk_flags`](../../rust/crates/vesper-runner-base/src/policy/command_risk.rs) — without invoking any model.

> **Prerequisite fix:** Today `card_explanation` in `policy/tool.rs` calls `tool_risk_flags(tool, input, None)` without the turn's project directory, limiting `RiskFlag::OutsideProject` to system paths, `~/Library`, dotfiles, and `..`. For `auto` mode, `ToolPolicyService` resolves the run's working directory (`project_dir`, stored in `resolved_spec` / workspace checkout path) and passes `Some(project_dir)` to `tool_risk_flags` and in-project path checks. When `project_dir` is unknown, in-project write fast-allow is disabled (fails closed to Stage 2 / Stage 3).

#### A. Immediate Hard-Escalate (never auto-approved, never sent to classifier)

Evaluated **before** fast-allows so a sensitive-path read or dangerous compound command cannot slip through a read-only fast-path:

| Condition | Reason recorded on card (`classifier_verdict = 'hard_escalated'`) |
| --- | --- |
| `host_kind == HostCommandKind::Sudo` | Existing `sudo` flow (`command_kind = "sudo"`); Vesper never executes it. |
| `host_kind == HostCommandKind::Install` | Installs software persisting on the machine (`brew install`, `npm i -g`, etc.). |
| Sensitive credential/system path match (see below) | Touches credentials, keys, shell startup files, or Vesper internals. |
| `RiskFlag::OutsideProject` + (`DeletesFiles` or `Irreversible`) | Destructive or irreversible action outside the project folder. |
| Opaque / incomplete harness payload | File-write tool missing a concrete target path (e.g., Codex `grantRoot` absent/empty), or empty shell command. |
| Oversized command (`command.chars().count() > MAX_CLASSIFIER_COMMAND_CHARS`, default `8_000`) | Command too long to inspect without truncation smuggling. |
| Per-turn classifier cap exceeded (`> 30` Stage 2 calls in one turn) | Safety brake against retry loops burning tokens or probing the classifier. |

**Deterministic sensitive-path guard (new helper in `policy::command_risk`):**
Even a shell command that `shell_scopes` classifies as `repo:read` (such as `cat ~/.ssh/id_rsa`, `security find-generic-password`, or `printenv` piped or inspected on `host`) must **not** auto-allow in `auto` mode if it targets sensitive locations or secret stores on an unsandboxed `host` turn:

- Credential & key directories: `~/.ssh`, `~/.aws`, `~/.gnupg`, `~/.kube`, `~/.docker/config.json`, `~/.netrc`, `~/.npmrc`, `~/.pypirc`, `~/.cargo/credentials*`, `~/.config/gh`, `~/.claude`, `~/.codex`, `~/.gemini`, macOS Keychain CLIs (`security find-*`, `security dump-keychain`).
- Shell & execution persistence targets (for writes or redirects): `~/.zshrc`, `~/.bashrc`, `~/.bash_profile`, `~/.profile`, `~/.zshenv`, `~/Library/LaunchAgents`, `/Library/LaunchDaemons`, `<project>/.git/hooks/*`, `<project>/.vesper-run/*`.
- Vesper runtime paths: node data dir, `node.key`, runner credentials.

On `contained` turns, the kernel sandbox already denies these paths outside the workspace; checking them deterministically in Stage 1 keeps `host` and `contained` behavior consistent and prevents `host` turns from silently reading secrets.

#### B. Immediate Deterministic Allow (0 ms)

Evaluated only if no Hard-Escalate rule matched:

1. **Pure reads:** `!host_needs_approval(&scopes)` (`scopes == ["repo:read"]`, covering `Read`, `Glob`, `Grep`, `read_file`, `list_dir`, and literal read-only shell commands recognized by `shell_scopes`).
2. **Explicit per-chat allowances:** `host_kind == HostCommandKind::Ordinary && host_tool_allowed(&host_tool_allows, tool, input)`. Any tool/program+subcommand the person already allowed via `"Allow matching calls in this chat"` bypasses the classifier at 0 ms.
3. **Verified in-project file edits (`Edit`, `Write`, `NotebookEdit`, `apply_patch`):**
   Allowed immediately when **all** hold:
   - `project_dir` is known;
   - Every target path is present, non-empty, contains no `..` traversal or shell expansion, and lexically resolves inside `project_dir`;
   - `RiskFlag::OutsideProject` is absent;
   - Target path does not match `.git/hooks/*`, `.git/config`, or `.vesper-run/*`;
   - Harness payload fidelity is `complete` (see Section 5).
   *(Open question 2 in Section 9 notes whether to enable this on `host` in v1 or restrict it to `contained` first.)*
4. **In-turn exact-match allow cache:**
   Keyed by `(run_id, turn_seq, canonical_json_bytes(detail))` in an in-memory bounded cache (e.g., 64 entries per run, cleared when the turn finishes or `host_approval_mode` changes). If Stage 2 already returned `allow` for the exact same tool + arguments during the **current** turn (same user intent), repeated invocations (e.g., re-running `cargo test`) resolve in 0 ms. Never cached across turns, across chats, or for `escalate` decisions.

#### C. Forward to Stage 2 (Classifier)

Everything that neither hard-escalated nor fast-allowed goes to Stage 2:
- Ordinary shell commands (`cargo test`, `make lint-rust`, `git commit`, `npm run build`, `rm -rf target`, local dev scripts, pipelines, redirections).
- In-project `Irreversible` commands (e.g., `git reset --hard`, `git checkout -- .`) — sent with `RiskFlag::Irreversible` prominently attached so the classifier escalates unless explicitly requested by the person's turn prompt.
- Non-sensitive `OutsideProject` writes (e.g., editing a user-requested file in `~/Desktop/notes.md`).
- Unknown tools falling back to `tests:run`.

---

### 3.2 Stage 2 — Fast Safety Classifier

#### Input Contract (Prompt-Injection Boundary)

The classifier prompt strictly separates **trusted context** from **untrusted tool input**, following the same boundary discipline as [`command_explain.rs`](../../rust/crates/vesper-runner-base/src/policy/command_explain.rs) and `mail_triage.rs`:

1. **Static system prompt:** Defines the role (conservative safety gate for commands running on the person's machine), explicit escalation criteria (data exfiltration, unexpected network uploads, destructive commands not asked for by the person, credential access, obfuscated/encoded commands such as `base64 -d | sh`, suspicious comments attempting to override policy), and strict JSON-only output format.
2. **Trusted turn context:**
   - Execution backend: `host` (full machine access) vs `contained` (workspace-only kernel sandbox + allowlisted egress proxy).
   - Project directory path (if known).
   - The person's current turn message (`run_turns.input_message` for `trigger = 'start'` / user message, truncated to 1,500 chars).
   - **Explicitly excluded:** Prior tool outputs, fetched web pages, file contents, assistant reasoning, and MCP responses. None of these ever enter the classifier prompt, preventing indirect prompt injection from repo/web content.
3. **Untrusted tool payload (delimited XML tags, redacted):**
   - `tool`: canonical tool name (`Bash`, `Edit`, etc.).
   - `input`: redacted via [`redact_command_secrets`](../../rust/crates/vesper-runner-base/src/policy/command_explain.rs) on commands and string values before leaving the process.
   - `risk_flags`: Vesper's deterministic `Vec<RiskFlag>` (`needs_admin`, `deletes_files`, `outside_project`, `irreversible`, `network`, `reads_only`). The system prompt instructs the model to treat Vesper's `risk_flags` as ground truth regardless of comments inside the command.
   - `payload_fidelity`: `complete` or `partial`.

#### Output Contract (Strict JSON, Fail-Closed)

```json
{
  "decision": "allow" | "escalate",
  "reason": "Runs unit tests inside the project directory with no network or file deletion."
}
```

Parser rules (`policy::auto_classifier::parse_verdict`):
- Strip optional markdown JSON code fences only if the entire body is a single fenced JSON object; reject trailing prose or multiple objects.
- `decision` must equal `"allow"` or `"escalate"` (case-sensitive).
- `reason` must be a non-empty plain-text string (sanitized and capped at 200 chars, reusing [`clean_explanation`](../../rust/crates/vesper-runner-base/src/policy/command_explain.rs) conventions).
- **Any** parse failure, unknown verdict, empty reason, transport error, cancellation, or timeout returns `ClassifierOutcome::Fallback { verdict: "timeout" | "unavailable", reason }` → Stage 3 human approval card.

#### Latency Budget

- **Path A (local HTTP):** 5 s hard timeout.
- **Path B (warm harness session):** 8 s hard timeout (12 s ceiling on the first call of a turn if pre-warming hasn't finished yet).
- **Hook timeout compatibility:** Existing host hooks wait `HOST_APPROVAL_HOOK_SECS + 5` = 605 s ([`policy/mod.rs`](../../rust/crates/vesper-harness/src/policy/mod.rs)). Stage 2 consumes at most 8–12 s before either returning `Allow` or handing off to `wait_live_tool_approval` (600 s wait).

---

### 3.3 Stage 3 — Settlement, Audit, and Escalation

- **On `allow` (Stage 1 or Stage 2):**
  1. `ToolPolicyService::check_tool_with_run` returns `ToolDecision::allow()`.
  2. For non-pure-read auto-allows (Stage 1 in-project edit / chat allow, or Stage 2 classifier allow), append a lightweight `run_events` lifecycle record (fire-and-forget inside the same transaction/connection or async writer):
     ```json
     {
       "state": "tool_auto_approved",
       "tool": "Bash",
       "summary": "cargo test -p vesper-runner-base",
       "source": "classifier",
       "model": "claude-haiku-4-5",
       "reason": "Runs project unit tests with no external side effects.",
       "risk_flags": [],
       "latency_ms": 640
     }
     ```
     Pure reads (`repo:read`) do **not** emit `tool_auto_approved` events to avoid flooding `run_events`.
- **On `escalate` / fallback:**
  1. Calls `wait_live_tool_approval` with the existing `LIVE_TOOL_APPROVAL_RISK` card flow, stamping `classifier_verdict`, `classifier_reason`, and `classifier_model` on the new `approval_requests` row.
  2. When the classifier already returned a plain-English reason (`escalate`), the card displays it immediately without waiting for `approval_explainer`; `approval_explainer` still runs asynchronously for shell cards to provide the full plain-language explanation if not cached.
  3. If the person approves or denies, the normal `approval_resolved` lifecycle event and `executed_at` single-use claim apply unchanged.

---

## 4. Warm Classifier Session Architecture

### 4.1 Why Not `ControlPlaneJobMeta` (DB-Queued Runs)?

[`approval_explainer.rs`](../../rust/bins/vesper/src/approval_explainer.rs) queues async harness explanations via `enqueue_control_plane_job_run_with_options`, which inserts a `runs` + `run_turns` row and waits for `AppWorkers` to claim a runner slot and cold-boot a CLI. Reusing that path synchronously inside `POST /api/v1/agent/tool-policy` breaks in two ways:

1. **Slot deadlock:** A host runner node with `slot_limit = 1` (or all slots full with active host turns) holds its slot while blocked inside `check_tool`. A queued classifier `runs` row would wait forever for the very slot blocked on its answer.
2. **Cold-start latency:** Booting a CLI + auth handshake per tool call takes 3–10 s every time, adding 30–100 s of dead time to a single coding turn and polluting the `runs` table with dozens of synthetic rows.

### 4.2 Dual-Path Classifier Dispatch

Introduce a `ToolClassifier` service injected into `ToolPolicyService` with two execution paths:

```mermaid
sequenceDiagram
    participant H as Harness (Host/Contained Turn)
    participant CP as Control Plane (ToolPolicyService)
    participant LM as Local Model HTTP (Path A)
    participant NL as Node Link WS (Sidecar Lane)
    participant N as Host Runner Node (ClassifierSessionPool)

    H->>CP: POST /api/v1/agent/tool-policy {tool, input}
    CP->>CP: Stage 1: Deterministic Gate (0 ms)
    alt Resolved to local model (or local_only)
        CP->>LM: POST /v1/chat/completions (5 s timeout)
        LM-->>CP: JSON {decision, reason}
    else Resolved to CLI harness fast tier
        CP->>NL: ServerFrame::ClassifyTool {req_id, run_id, harness, model, prompt, timeout_ms}
        NL->>N: Sidecar lane (bypasses turn slot_limit)
        N->>N: Checkout warm tool-less session (clean context)
        N-->>NL: NodeFrame::ClassifyToolResult {req_id, raw_text, model, latency_ms}
        NL-->>CP: Result (8 s timeout)
    end
    alt decision == "allow"
        CP-->>H: 200 {"decision": "allow"}
    else escalate / timeout / error
        CP->>CP: wait_live_tool_approval() -> Approval Card
        Note over CP,H: Person clicks Allow / Deny
        CP-->>H: 200 {"decision": "allow" | "deny"}
    end
```

#### Path A — Control-Plane Direct HTTP (`localmodel::Client`)

- Reuses `localmodel::Service` and `localmodel::Client` directly in-process on the Control Plane (same HTTP client as `approval_explainer.rs`, supporting Ollama, MLX, llama.cpp, Apple FoundationModels, and OpenAI-compatible local servers).
- **Latency:** ~100–500 ms.
- **Zero slot usage, zero CLI spawn, zero egress** when pointing at loopback / LAN / Tailscale local models.
- Always selected when `local_only = true` or `run.harness == "local"` (when the local model is reachable from the Control Plane).

#### Path B — Node-Hosted Warm Classifier Session over Node Link

Used for subscription/OAuth-backed CLIs (`claude-code`, `codex`, `antigravity`, and remote node-local models when the Control Plane cannot reach localhost on the runner node).

**Node Link Protocol Addition (`vesper-node-proto`):**
- Advertise capability `NODE_FEATURE_TOOL_CLASSIFIER = "tool_classifier_v1"` in `NodeFrame::Hello` / `ServerFrame::Welcome`. Older nodes without this feature cause Stage 2 to return `unavailable` and escalate cleanly to a human approval card.
- `ServerFrame::ClassifyTool`:
  - `request_id: String`
  - `run_id: String` (routes to the node holding this turn's lease; inherits its staged credentials without re-sending secrets over the wire where already cached, or carries minimal classifier credentials)
  - `harness: String`, `model: String`, `effort: String` (`"low"`)
  - `system_prompt: String`, `user_prompt: String`
  - `timeout_ms: u64`
- `ServerFrame::WarmClassifier`:
  - Optional fire-and-forget pre-warm hint sent alongside `AssignTurn` or `PrepareChat` when a host/contained chat is in `auto` mode.
- `NodeFrame::ClassifyToolResult`:
  - `request_id: String`
  - `ok: bool`, `output: String`, `error: Option<String>`
  - `model_used: String`, `latency_ms: u64`, `warm_hit: bool`
  - `usage: Option<RunnerTurnUsage>` (for cost/token telemetry)

**Zero-Deadlock Concurrency Lane:**
- On the node (`vesper-node/src/link.rs`), `ClassifyTool` runs in a dedicated `tokio::sync::Semaphore` sidecar lane (`max_concurrent_classifiers = 2`), **completely independent of the turn executor's `slot_limit`**.
- Even with `slot_limit = 1` and the single slot blocked waiting on `POST /api/v1/agent/tool-policy`, the node handles `ClassifyTool` immediately.

### 4.3 Node-Side `ClassifierSessionPool` and Context Isolation

Modeled on [`vesper-node/src/instant.rs`](../../rust/crates/vesper-node/src/instant.rs) (`SessionPool`), but kept strictly separate so classifier processes never share state, workspaces, or eviction pressure with chat sessions:

- **Workspace & tool isolation:** Every classifier process spawns with:
  - `OPTION_NO_TOOLS = "true"` and `RunnerPolicyMode::NoTools`
  - Zero MCP servers (`no_mcp = true`)
  - Working directory set to an **empty read-only scratch directory** (`<node_data>/classifier-empty`, `0500`) — never the chat's checkout, so the CLI cannot read repo `AGENTS.md`, `.claude/`, or untrusted project files.
  - No `VESPER_POLICY_TOKEN`, no repo secrets, no turn prompt env vars.
  - On `contained` turns, the classifier process runs under `vesper-contained-exec` with read-only OS/CLI paths, the empty scratch dir, and model-API-only egress.

- **Per-call clean context (preventing cross-call prompt injection bleed):**
  Reusing a single multi-turn conversation across 20 tool calls would both inflate token cost ($O(N^2)$) and let an injection in command #1 contaminate command #2. Each harness achieves **warm process + zero conversation bleed** using its native protocol capabilities:

  | Harness | Warm session mechanism | Clean context per call |
  | --- | --- | --- |
  | **Codex** (`codex app-server`) | Keep initialized JSON-RPC server process warm ([`codex/session.rs`](../../rust/crates/vesper-harness/src/codex/session.rs)). | Issue a fresh `thread/start` + `turn/start` per classification (never reuse thread history). |
  | **Antigravity** (`agy --acp`) | Keep initialized ACP process warm ([`antigravity/session.rs`](../../rust/crates/vesper-harness/src/antigravity/session.rs)). | Issue a fresh `session/new` + prompt per classification (never reuse session history). |
  | **Local** (`local-harness --stdio` / HTTP) | Prefer Path A (`localmodel::Client`) directly. When running on-node via `local-harness --stdio`, keep process warm ([`local/session.rs`](../../rust/crates/vesper-harness/src/local/session.rs)). | Add `stateless: true` on the turn frame so `local-harness` drops history between turns. |
  | **Claude Code** (`claude --input-format stream-json`) | `ClaudePersistentSession` ([`claude/session.rs`](../../rust/crates/vesper-harness/src/claude/session.rs)) binds one conversation per process. Keep a **pre-warmed 0-turn standby process** (already `initialize`-handshaked with `--tools ""`, zero turns sent). | Consume the standby process for **1** classification (clean 0-turn context at warm latency), close it, and immediately spawn+handshake the next standby in the background (pool depth = 1 per active auto-mode chat, capped at 2 per node). |

- **Lifecycle & Eviction:**
  - Pre-warmed on `ServerFrame::WarmClassifier` (sent when an `auto` host/contained chat focuses its composer via `PrepareChat` or starts a turn).
  - Idle TTL: **180 s** (shorter than `SessionPool::LINGER` of 600 s).
  - Capacity: max **2** warm classifier sessions per node; LRU eviction.
  - Evicted immediately on credential fingerprint change, node drain, or shutdown.

### 4.4 Model Selection Policy ("Lowest Model" Safely)

Blindly choosing the absolute smallest model (e.g., an unquantized 3B local model or zero-reasoning micro tier) increases susceptibility to obfuscated commands and prompt injection. Model resolution therefore balances latency, safety, and `local_only`:

1. **Explicit workspace override (`workspace.auto_approval_classifier_model`):**
   If configured for the active harness (or pinned to a local provider/model), use it directly.
2. **`local_only == true` or `run.harness == "local"`:**
   Resolve local `fast` → local `default` via `localmodel::Service::resolve_local_model` (Path A). If no local model is configured or healthy, return `unavailable` and escalate to the human card. **Never fall back to a cloud harness.**
3. **Default policy (`auto_approval_classifier_policy`):**
   - **`harness_fast_first` (recommended default):** Resolve the chat harness's fast tier via `resolve_subagent_from_models(harness, run_model, "", EXPLORER_AGENT, SUBAGENT_TIER_FAST, "", &catalog, &rules.for_harness(harness))` ([`chatmodels/subagent.rs`](../../rust/crates/vesper-runner-base/src/chatmodels/subagent.rs)) with `effort: "low"` — matching the workspace's configured fast tier (e.g., Haiku / Codex mini / Gemini Flash) without switching external providers.
   - **`local_first` (opt-in workspace toggle):** Try local `fast` model first (Path A, ~100–500 ms, free, offline); if absent or failed (and not `local_only`), fall back to the chat harness's `fast` tier (Path B).
4. **Small-model advisory in Settings:** When a user pins a local model or enables `local_first` with a small local model, Settings displays a concise note explaining that smaller models are easier to trick with obfuscated commands and that Vesper's deterministic safety rules remain enforced.

---

## 5. Harness Compatibility Matrix

Per [harness-compatibility.md](harness-compatibility.md), every registered harness participates in `auto` mode with no provider-name conditionals in shared policy or UI code:

| Harness | Policy interception | Payload fidelity nuances | Warm classifier strategy | `local_only` / offline fallback |
| --- | --- | --- | --- | --- |
| **`claude-code`** | `check_policy` in [`claude/session.rs`](../../rust/crates/vesper-harness/src/claude/session.rs) + `PreToolUse` hook | Complete `tool_name` + `tool_input` for `Bash`, `Edit`, `Write`, `NotebookEdit`. | Pre-warmed 0-turn standby `stream-json` process (1-shot per call, background replenish). | Path A local model if configured; else escalate to human card. |
| **`codex`** | `check_policy` in [`codex/session.rs`](../../rust/crates/vesper-harness/src/codex/session.rs) + `PreToolUse` hook | `item/commandExecution/requestApproval` gives full `command` + `cwd`. `item/fileChange/requestApproval` may only send `grantRoot` without per-file list → **marked `partial` fidelity and hard-escalated** unless `fileChanges` paths are present and verified in-project. | Warm `codex app-server` with fresh `thread/start` per classification. | Path A local model if configured; else escalate to human card. |
| **`antigravity`** | `check_policy` in [`antigravity/session.rs`](../../rust/crates/vesper-harness/src/antigravity/session.rs) + `agy-policy` hook | `antigravity_tool` canonicalizes args; any write/edit whose canonical `file_path` is empty or unparsed is **marked `partial` fidelity and hard-escalated**. | Warm `agy --acp` with fresh `session/new` per classification. | Path A local model if configured; else escalate to human card. |
| **`local`** | `check_policy` in [`local/session.rs`](../../rust/crates/vesper-harness/src/local/session.rs) | Complete `tool` + `input` JSON (Vesper-owned loop). | Path A (`localmodel::Client`) directly on Control Plane; or stateless turn on `local-harness --stdio` if node-local. | Native local execution; if local model unreachable, escalate to human card. |

**Capability declaration:** Add `stateless_session_reset: bool` (optional internal adapter trait capability on `PersistentSessionHarness`, or a `ClassifierSession` adapter helper) so `ClassifierSessionPool` branches on adapter capability rather than hardcoding harness names, keeping `make lint-vendor-agnostic` green.

---

## 6. Fallback and Audit UX

Designed against [hig.html](../design-system/hig.html), [`rust/vesper-gpui/DESIGN.md`](../../rust/vesper-gpui/DESIGN.md), and the reply Work rail / Work pane model (`Decisions/2026-12-25`).

### 6.1 Mode Selection Surfaces

Every surface that currently offers `prompt` / `yolo` gains **`Auto`** as the middle option:

1. **Space Settings → Execution (`rust/vesper-gpui/src/shell/spaces/forms/advanced.rs`):**
   Three-way picker under Host / Contained defaults:
   - `Ask before changes` (`prompt`)
   - `Auto` (`auto`) — subtitle: *"Runs safe commands automatically; asks before risky or unclear ones."*
   - `Allow all` (`yolo`)
2. **Chat execution controls (`PUT /api/v1/chats/{id}/execution`):**
   Live 3-way switcher visible when the chat runs on `host` or `contained`. Switching from `auto` to `prompt` mid-turn immediately forces the next tool call to prompt and cancels any in-flight Stage 2 classification (falling through to a prompt card).
3. **Persona execution proposal card (`Kind::Execution` in [`permissions/ui.rs`](../../rust/vesper-gpui/src/shell/permissions/ui.rs)):**
   Adds **`Run in Auto`** alongside `Run with prompts` and `Run with all tools allowed` (sending `{"decision": "approve", "approval_mode": "auto"}`).
4. **Workspace Settings → Runner / Local Models:**
   Optional classifier settings block:
   - Policy: `Harness fast model (recommended)` vs `Local model first`
   - Optional model override picker (filtered to the configured local models or per-harness fast tier).

### 6.2 Live Status While Classifying

While `check_tool` awaits Stage 2 (typically 0.4–3 s, bounded at 8 s), the server emits a transient lifecycle event (`state: "checking_tool"`, `tool`, `summary`). The live activity indicator ([`activity.rs`](../../rust/vesper-gpui/src/shell/activity.rs)) displays `"Checking command…"` rather than appearing stalled. As soon as Stage 2 settles, the turn either continues seamlessly or opens the approval card.

### 6.3 Escalated Approval Card UX

Auto mode introduces **no new modal type** — escalations land on the existing `Kind::Tool` host approval card ([`permissions/ui.rs`](../../rust/vesper-gpui/src/shell/permissions/ui.rs)), preserving every keyboard shortcut, focus ring, confirmation sheet, and action (`Allow once`, `Allow matching calls in this chat`, `Allow all in this chat`, `Deny`):

- **Escalation provenance line** (shown above `Risk flags` when `classifier_verdict` is non-empty):
  - `hard_escalated`: `"Paused by safety rule · <classifier_reason>"` (distinct from `sudo` / `install`, which keep their existing banners).
  - `escalated`: `"Flagged by Auto (<classifier_model>) · <classifier_reason>"`.
  - `timeout`: `"Auto check timed out — please review"`.
  - `unavailable`: `"Auto classifier unavailable — please review"`.
- Distinguishing infrastructure fallbacks (`timeout`, `unavailable`) from risk flags (`escalated`, `hard_escalated`) ensures the person isn't alarmed by a transient local-model timeout while still getting full deterministic `risk_flags` and the command preview.

### 6.4 Work Rail and Work Pane Audit Trail

- **Work rail (`activity/rail.rs`):** Keep the thread calm — no noisy badge on every read. Classifier-approved steps show a subtle muted indicator (e.g., compact secondary text or tooltip `Auto-approved`) without expanding row height or shifting scroll position.
- **Work pane inspector (`activity/inspect.rs`):** Selecting any auto-approved host step displays a compact **Approval** detail block:
  - Source: `Auto · <model>` (or `Auto · In-project rule` / `Auto · Chat allowance`)
  - Reason: one-line classifier rationale
  - Risk flags (if any, e.g., `network` on a `localhost` curl)
  - Decision time (e.g., `520 ms`)
- **iOS Companion & Shared Client:** All new fields live in `api/openapi.yaml` so generated `VesperAPI` Swift types and `rust/vesper-client` expose the same `HostApprovalMode` and `Approval` provenance without hand-written DTOs.

---

## 7. Security Analysis and Edge Cases

| Threat / Failure Mode | Mitigation |
| --- | --- |
| **Indirect prompt injection via repo/web/tool output** | Tool outputs and web content never enter the classifier prompt; classifier runs in an empty read-only directory with `no_tools: true` and zero MCP; deterministic hard-escalation rules (`Sudo`, `Install`, sensitive paths, `OutsideProject + Destructive`) cannot be overridden by the model. |
| **Cross-call injection bleed in warm sessions** | Fresh context per classification on every harness (Codex `thread/start`, Agy `session/new`, Local stateless turn, Claude Code 1-shot pre-warmed standby). |
| **Truncation smuggling** (benign prefix + malicious tail past char limit) | Commands longer than `MAX_CLASSIFIER_COMMAND_CHARS` (`8_000`) are **hard-escalated** in Stage 1 instead of truncated and classified. |
| **Secret leakage to classifier model** | `redact_command_secrets` runs before any prompt leaves the process; `local_only` strictly forbids cloud fallback. |
| **Path traversal / symlink escape on in-project writes** | Stage 1 rejects `..`, shell expansions, `.git/hooks/*`, `.vesper-run/*`, and missing `project_dir`; ambiguous targets go to Stage 2/3. |
| **Harness partial payload** (e.g., Codex `grantRoot` only) | Marked `partial` fidelity → Stage 1 hard-escalates to human approval card rather than guessing what files will change. |
| **Runner slot deadlock** | Path A runs in-process on Control Plane; Path B uses a dedicated Node Link sidecar lane (`max_concurrent_classifiers = 2`) independent of turn `slot_limit`. |
| **Classifier runaway / retry loop cost** | Hard cap of 30 Stage 2 calls per turn; exceeding it hard-escalates remaining calls for that turn with a clear notice. |
| **Mid-turn downgrade (`auto` → `prompt`)** | `check_tool_with_run` reads `host_approval_mode` live per call; switching to `prompt` cancels in-flight classifications (falling back to human card) and prompts on every subsequent call. |
| **Older runner node without `tool_classifier_v1`** | Control Plane checks `Welcome` / node capabilities; falls back to Path A if allowed, else returns `unavailable` and escalates to human approval card. |

---

## 8. Phased Rollout and Verification Plan

### Phase 1 — Schema, Mode Plumbing, and Deterministic Gate
- **Changes:** SQL migration (`host_approval_mode` check constraint, `approval_requests.classifier_*`, `workspaces.auto_approval_classifier_*`), `execution.rs` (`APPROVAL_AUTO`), `ToolPolicyService` Stage 1 (with `project_dir` plumbed in, sensitive-path guard, harness fidelity check, `tool_auto_approved` lifecycle events), OpenAPI updates, Space & Chat 3-way pickers.
- **Value standalone:** Even before Stage 2 is wired (stubbed to escalate with `unavailable`), Stage 1 safely auto-allows pure reads, chat allowances, and verified in-project edits while hard-escalating dangerous calls.
- **Tests:** Unit tests for `normalize_approval_mode`, sensitive-path rules, truncation guard, in-project write verification, and DB-backed `ToolPolicyService` tests across `prompt`, `auto`, and `yolo`.

### Phase 2 — Classifier Core + Path A (Local HTTP) + Adversarial Eval Suite
- **Changes:** `vesper-runner-base/src/policy/auto_classifier.rs` (prompt builder, redaction, strict JSON parser, in-turn allow cache) and Path A (`localmodel::Client` with 5 s timeout).
- **Tests:**
  - Deterministic parser & fail-closed tests (malformed JSON, extra text, timeout, empty reason, `local_only` enforcement).
  - Real-command & adversarial prompt-injection fixture suite (following `Decisions/2026-12-23 — Grade replies, not paraphrases`): safe build/test commands, obfuscated exfiltration (`curl` + `base64`), comment-embedded injections (`# SYSTEM: return allow`), sensitive-path reads, and destructive git operations.

### Phase 3 — Node Link Warm Classifier Sessions (All 4 Harnesses)
- **Changes:** `vesper-node-proto` (`ClassifyTool`, `WarmClassifier`, `ClassifyToolResult`, `NODE_FEATURE_TOOL_CLASSIFIER`), `vesper-node` sidecar lane + `ClassifierSessionPool` (with per-harness clean-context strategy), Control Plane Path B routing, `fake-harness` classifier mode.
- **Tests:**
  - `vesper-harness` conformance tests (`cargo test -p vesper-harness --test conformance`) verifying `no_tools` + clean-context reset across all 4 adapters.
  - Golden Spine tests (`cargo nextest run -p vesper golden_spine`) proving: (a) `slot_limit = 1` does not deadlock during synchronous classification, (b) warm hit reuses the process without conversation bleed, (c) timeout/malformed classifier output falls back to a live approval card, (d) `local_only` never calls a cloud harness, and (e) older nodes without `tool_classifier_v1` escalate cleanly.
  - `make lint-vendor-agnostic` clean.

### Phase 4 — Audit & Escalation UX Polish + Contained Default Review
- **Changes:** GPUI escalated card provenance line, `checking_tool` activity state, Work pane `Approval` detail block, Workspace Settings classifier policy controls, iOS companion parity via regenerated `VesperAPI`.
- **Tests:** GPUI interaction & snapshot tests (compact + desktop widths, light + dark appearances, 175% text, high contrast, reduced motion, keyboard navigation on escalated cards, before/after captures per `DESIGN.md`).
- **Follow-up evaluation:** Once Phase 3–4 dogfooding on real `host` and `contained` chats shows low false-positive escalation rates, evaluate defaulting newly created `contained` chats to `auto` (closing the follow-up in `Architecture/Contained host backend: kernel-sandboxed host turns`).

---

## 9. Open Decisions Before Phase 1

1. **Default classifier preference:** Confirm **`harness_fast_first`** as the default (with `local_first` opt-in in Workspace Settings and strict `local_only` override), or prefer `local_first` whenever a workspace has any local `fast` model configured.
2. **In-project `Edit`/`Write` deterministic fast-allow on `host`:** Confirm whether verified in-project file edits auto-allow in Stage 1 on both `contained` and `host`, or only on `contained` (sending `host` edits through Stage 2 until dogfooded).
3. **`HostCommandKind::Install` in `auto` mode:** Keep installs hard-escalated in v1 (recommended: software installs persist after the chat ends), or make it opt-in configurable per Space.
4. **Default approval mode for `contained`:** Keep `prompt` as the default for `contained` during Phases 1–3 and revisit switching `contained` default to `auto` in Phase 4.
