# Running and developing Vesper

[← Back to the project](../README.md)

## Run locally

Vesper ships as the macOS app: it embeds Postgres, keeps blobs in a local
directory and runs agents in Apple Virtualization microVMs
([native app notes](dev/native-mac-app.md)).

```sh
make mac-app   # auto-rebuild stale VM images, build Vesper.app, install to /Applications
```

Builds are ad hoc signed and not notarised; a DMG downloaded from a release needs
`xattr -cr /Applications/Vesper.app` once. Details: [macos/README.md](../macos/README.md),
[updates and releases](dev/mac-updates.md).

To work on Vesper itself, `make dev` runs the API and Next on the host against
a local Postgres (see [Develop](#develop)).

The first boot creates an empty workspace with one local user and an Assistant
with all persona permissions enabled. A signed-in browser acts as that user.
The first visit opens the Welcome Wizard in the new-chat welcome, hosted by
your Assistant: your name, what you do and an optional photo; a harness to run
on (Claude Code, Codex or Antigravity, as a subscription login or an API key, verified by
listing its models; Antigravity takes only a Gemini API key; Codex or Antigravity is needed for
image generation); and a first
persona, described in your own words and drafted by the Assistant. It shows
until you finish it; afterwards only its harness step comes back, whenever no
harness is connected. Settings → Run setup again starts it over. Ticket agents use your profile's primary email for
commits and coding chats can choose among its addresses: set them in
Customization → Profile, or with `LOCAL_USER_NAME` and `LOCAL_USER_EMAIL` before
first boot. Settings → Open setup checklist shows what is still missing.
The Northwind Labs demo is opt-in with `SEED=true`; existing databases are left as-is.

### Signing in

The API serves the app only to a signed-in browser. Agent containers can reach
everything the app serves, so arriving at the API proves nothing; a browser
signs in with the owner's password or a one-time link.

**First run.** A fresh install is unclaimed: open it and the sign-in page asks
for a username and password. The first browser to set them claims the install
for good and stays signed in for a year (an HttpOnly, `SameSite=Strict`
cookie). Until then whoever reaches the port could claim it, which is why the
app listens on loopback only. Installs
from before passwords existed stay claimed; add a password in Settings → Sign-in.

**Other devices** sign in with the username and password. Ten wrong guesses
in 15 minutes pause password sign-in until the window passes.

**Locked out**, or no password yet:

```sh
make signin    # → http://localhost:8080/…/sign-in?code=…
```

Open it within 15 minutes. It works once and drops you into the app. The API
also logs a link at startup while a claimed install has no password and no
signed-in client. `make signin` reads the dev database (`make dev`),
defaulting `WEB_URL` to `http://localhost:8080`. Agents are unaffected: they use bearer tokens on
`/mcp` and `/api/v1/agent/`.

### Running agents

Assign a ticket to an agent, then **Review & dispatch** it. The runner
runs each turn in a microVM booted from the agent image
([`deploy/agent-base`](../deploy/agent-base/Dockerfile), with Claude Code, Codex
and Antigravity installed). Before dispatching:

- under `make dev`, set `SECRETS_KEY` in `.env` (`openssl rand -base64 32`); the app manages its own;
- add or sign in to the harness credentials in **Settings → Connections & secrets**: `harness:anthropic`
  for Claude Code, `harness:openai` for Codex, and `harness:google` (via Google Antigravity sign-in)
  for Antigravity. Use **Sign in** in Settings to sign in directly;
- add `git:pat` (a GitHub token) and a repo URL for the project, if agents should
  clone, push and open PRs. Open PRs are polled every 60s: merged → Done.

> **Security:** each turn runs in its own microVM with no mounts from your
> machine. v1 is meant for a single developer laptop.

### Personas that do the work

Agents are personas. Open **Customization › All personas** to see who chats and who works. On a
persona's profile, **What it does** picks *Chat only* or *Takes tickets*, and
**Show in chat list** keeps a worker out of the chat switcher. **Work settings** opens its harness,
model, work brief, permissions and limits. A persona gets help within its own runs: the
harness's sub agents, and `delegate`, which starts a fresh copy of the persona on a slice
of the ticket (see *Token-efficient execution* below). Its tone and style reach its runs too; its
work brief reaches runs only. A run can search your project and work memories and the persona's
own, nothing else you've told your personas. Turning work off waits until it has no open tickets
or runs.

### Runner tools and project libraries

Keep the running dependency list in Git:

- Shared tools: [`deploy/agent-base/Dockerfile`](../deploy/agent-base/Dockerfile)
  installs the toolchains and pinned harness CLIs, sccache, and Chromium system
  libraries once per image build. The Rust toolchain is pinned in
  [`rust-toolchain.toml`](../rust-toolchain.toml). Rebuild the guest images with `deploy/microvm/build-images.sh`.
- Project libraries: add `.lazyagents-deps.json` to the repository root. The
  manifest lists tool requirements and directories; exact library versions stay
  in `go.mod`/`go.sum` and `package-lock.json`. This repository includes an example:

```json
{
  "version": 1,
  "required_tools": ["git", "gh", "cargo", "python3", "rg", "make"],
  "go_modules": ["server"],
  "npm_projects": ["web"],
  "playwright": ["web"]
}
```

The runner checks tools, downloads Go modules, installs locked npm packages
(including dev dependencies), and installs Chromium before starting model work.
Coding chats skip Chromium so a new chat answers sooner; the first browser test
installs it with `npx playwright install chromium`, as Playwright's error says.
It also prepares delegated worktrees, even for read-only agents. A continued
worktree reuses npm packages when its lockfile, package manifest, and Node/npm
versions match. A missing tool or failed install fails workspace setup with an
`Environment setup failed` message. Repositories without the manifest retain
existing setup behavior. Agent/project setup commands run after dependency setup.
Changes take effect after updating the API/runner binaries; repository manifests
must be on the branch that new runs clone. Existing workspaces are not rewritten.

Runs share a persistent dependency cache at `/cache`; workspace
cleanup preserves it. It holds Go modules, npm downloads, Playwright browsers
and the Go build cache (`/cache/go-build`), so a new chat doesn't compile its
dependencies from scratch. Each checkout owns its own `node_modules`. Codex grants cache writes to
execution/repository writers; scoper keeps read-only tool permissions. Shared
caches are intended for projects trusted by the same user, not unrelated tenants.
Playwright browser versions follow the project lockfile; Linux OS library changes
require rebuilding the agent image. Database servers/credentials remain explicit
project configuration, not package dependencies.

The tool policy recognizes read-only shell sequences, pipelines, numeric `sed`
print ranges, and system-shell wrappers such as `/bin/zsh -lc 'rg ...'`. Dynamic
commands, file writes, and unknown programs still require `tests:run`. Ordinary
`git push` requires `repo:write`; combining it with test execution requires both.
Hooks are a best-effort check; the harness/OS sandbox remains the isolation boundary.

### View the runner environment

Open **Settings → Runner environment**, or follow **Environment** from a run log.
The page shows live runner capacity alongside the latest recorded setup per
runner and project: tool versions, direct Go/npm dependencies, Chromium setup,
and shared versus workspace cache availability. Select a project/runner to
inspect its report, or use a run's link for its historical snapshot. Reports are
stored in run events and survive workspace cleanup and runner shutdown.

These are observations from setup, not a live scan of the host. New reports
require the updated runner and a new workspace setup; older runs show a clear
empty state. Failed dependency installs retain their error and any inventory
collected before the failure. Refresh only reloads reports; it does not install
packages or start agent work.

### Behind a TLS-inspecting proxy (Zscaler)

A company proxy that inspects HTTPS re-signs every connection with its own root
certificate. Your Mac trusts it; agent VMs don't, so turns fail with errors like
`self-signed certificate in certificate chain`. Give the VMs that root:

1. Gather the root and any intermediate certificates (`.pem`, `.crt`, or `.cer`
   in either PEM or binary DER format), or export them from Keychain as PEM:
   `security find-certificate -a -c Zscaler -p /Library/Keychains/System.keychain > ~/zscaler-root.pem`
   (change `Zscaler` to the certificate's name in Keychain Access for another proxy).
2. Choose one or more certificate files in **Settings → Power & Stack → Corporate root certificates**,
   or set `RUNNER_EXTRA_CA_FILE` to their colon-separated absolute paths, then restart the local stack.

Each VM (including utility VMs used for harness sign-in, model listing, and
usage checks) adds the certificates to its system bundle when it boots, writes
`ssl-cert-file` into `/etc/nix/nix.conf` for `nix` and `nix-daemon`, and sets
`NODE_EXTRA_CA_CERTS`, `CODEX_CA_CERTIFICATE`, `REQUESTS_CA_BUNDLE`,
`SSL_CERT_FILE`, `NIX_SSL_CERT_FILE`, `CURL_CA_BUNDLE`, and `GIT_SSL_CAINFO`. A
file holding anything other than certificates is refused; the app logs why and
starts the runner without extra roots. Containers that a turn starts with Docker
keep their own trust store. This only fixes trust: a proxy that blocks a host
still blocks it.

### Open a run's code

By default a run's checkout lives inside its VM's disk, which you can't open from
your machine. To work in it alongside the agent (in Neovim, an IDE, a second
terminal), keep checkouts in a folder on your machine instead:

1. Set `RUNNER_HOST_WORKSPACES_DIR` to an absolute path, such as
   `/Users/you/vesper/workspaces`, and restart the runner.
2. Turn on **Settings → Runner backends → Host folders**.

New runs then check out into `<folder>/<run id>`. The chat header and the run
page show that folder with a button to copy the path. The agent still sees it at
`/workspace` in its VM, nothing else of your machine is mounted, and its
home directory (harness sessions, the SSH key) stays in the VM's disk.

- **Only new runs change.** A run that already has a workspace keeps it, and
  turning the setting off leaves existing folders where they are.
- **The folder goes away with the workspace.** Completed runs and chats idle for
  `RUNNER_CHAT_IDLE_TTL_S` are cleaned up as usual. Unpushed work is pushed to a
  hidden `refs/vesper/checkpoints/...` ref first, so edits of yours that it
  hasn't pushed are saved there. It isn't a branch, so GitHub's branch list
  doesn't show it; `git fetch origin refs/vesper/checkpoints/...` gets it.
- **Edit between turns when you can.** While a turn runs, the agent writes to the
  same files, so expect your editor's "file changed" prompts. Running git at
  the same time as the agent can hit `index.lock`.
- **Let the agent push.** The checkout's git config points push credentials at
  paths inside the container, so `git push` from your machine fails. Reading,
  editing and committing locally all work.
- **File ownership.** Turns run as uid 1000; the shared folder maps that to you.
- Don't remove `RUNNER_HOST_WORKSPACES_DIR` while runs use their folders: the runner
  then can't find those checkouts, and a chat starts over in a fresh one.

### Chat

Select a project, open **Chat** in the sidebar, and choose **New chat**. Select
a harness/model, type a message, and send with Enter (Shift+Enter adds a newline).
Chats appear in the history panel so you can return to the conversation later.
Keep a runner online. It requires `harness:anthropic` for Claude Code,
`harness:openai` for Codex and `harness:google` for Antigravity in **Settings → Connections & secrets**.
Unavailable models are disabled in the picker.

Change the picker before sending to use a different model or harness for the
next reply. Model changes on the same harness resume its session. A harness
change starts a fresh session with a bounded transcript handoff; hidden reasoning,
tool results and older messages outside the budget do not transfer.

Use **Add context** or type `[[` to attach a wiki page, artifact or ticket.
**Start chat** on a context item's page opens a chat with that item attached.
The assistant can read project context through Vesper MCP; pages it reads
appear under **Sources**. Replies arrive when a turn finishes. **Stop** cancels
the current turn; **Save to wiki** and **Save as artifact** preserve a reply.
Chats use a scratch workspace and read-only context tools.

The real Claude Code → Codex smoke is still pending API/runner mode alignment and
a chat-capable runner; automated fake-harness coverage does not establish provider parity.

### Token-efficient execution

Ticket agents work directly in their persistent harness session by default.
Routine scoping, implementation, and shipping do not require separate agents.
Delegation remains available for substantial independent work, missing
capabilities, explicit requests, and independent review of risky or large changes.
Existing review requests for changes still block Done. Enable **Require
independent review before Done** in an agent's Runtime settings to enforce an
approval gate for every ticket that agent runs. Acceptance criteria, scopes, and
human approvals remain required.

Every persona run on Claude Code or Antigravity, chats and ticket runs alike,
can start the harness's own sub agents, and its prompt encourages it to when the
work splits into independent parts or needs a broad read it only wants the
conclusion of:

- `explorer` searches and reads code on a cheap model (`explorer_model`,
  default `haiku-5.5`; agy's flash tier) and returns only its conclusions.
- `helper` takes a self-contained task on the lead's model, with the file,
  shell and web tools the run itself may use and none of Vesper's MCP tools.
  In a read-only chat it only reads.

Every tool call a sub agent makes goes through the run's policy hook, so scopes
and approvals hold inside it. They share the lead's checkout; for parallel edits
that need their own worktree and checks, a ticket run uses `delegate`. Set the
harness option `subagents` to `"false"` in a persona's definition to turn both
off, or `explorer` to `"false"` to drop only the explorer. Codex runs, asides
and `no_tools` turns never get them (see `docs/contracts/ADR-explorer.md`).

Context rollover continues a main agent in a fresh session, briefed from the
ticket, its plan, git and the delegation report, so a long run stops re-reading
its whole history on every call. It fires only when a lead's delegations finish
(the agent is woken with their results) and its last reported context is at
least `ROLLOVER_CONTEXT_TOKENS`; a run that never delegates never rolls over,
and Codex runs, which don't report context, never do. It's off (`0`) by
default; `150000` was chosen from measured runs.

Managed `claim_ticket` responses include the ticket (`ticket_details`, same as `get_ticket`) but no longer repeat instructions and memory already
available in the workspace. Agents are instructed to read only relevant context
and reuse it on resume. New definitions default to **Selective** memory: at most
three relevant previews, with full pages fetched only when needed, within a
1,500-token budget. Existing explicit Index/Linked/Search settings are preserved;
choose Selective on an existing agent's Memory card to use the new selection.
Attached artifacts are still available locally, and duplicate memory/artifact
copies are skipped.

Run logs, usage events, chat replies, and agent run history distinguish cached
input, uncached input, output, and input with an unavailable cache breakdown.
Total tokens include cache reads; cache hits are not added again. Historical
breakdowns are recovered from saved turn usage where available. Unsupported or
self-reported usage stays unknown rather than being labeled uncached. Prices and
provider limits still depend on the harness/provider; cache counts are not a
spend or subscription-limit estimate.

### Skills

An agent definition can carry **skills**: reusable playbooks (a name, a one-line
"use when…" description, and markdown instructions). On Claude Code they're
written into the run workspace as native skills (`.claude/skills/<name>/SKILL.md`,
git-excluded), so the agent loads a skill's body only when a task matches its
description. On Codex they use native discovery under
`.agents/skills/<name>/SKILL.md`. Antigravity has no documented skills folder, so it gets the
same playbooks under `.lazyagents/skills/` with an index in `AGENTS.md`. Edit them in the agent's
**Skills** card.

`examples/skills/` holds a starter library, and
`python3 examples/attach-skills.py` attaches it to the starter agents
(`tech-lead`, `implementer`, `code-reviewer`, `scoper`). It's idempotent.

### Patterns

Reusable team conventions (architecture patterns, coding styles) live in a
curated, workspace-wide wiki area, separate from agents' run notes
(`agents/<handle>/`) and project decisions (`Architecture/ADR - …`).

- Published patterns are atomic notes at `Patterns/<Topic>/<Title>`. Topic is
  one of Go, React, Postgres, Testing, API, Architecture, Process; the title is
  short and imperative ("Wrap errors with context").
- The body starts with `Topic: <topic>` and `Tags: tag1, tag2` (2-5 lowercase
  tags), then the sections When to use, Rule, Example, When not to use, Related.
- Agents look conventions up with `find_pattern({q, topic?, limit?})` before
  implementing. Search tolerates typos and partial words (`eror wrap`, `pgx`);
  an empty `q` lists everything. The web API is `GET /api/v1/wiki/patterns`.
- Agents propose with `propose_pattern({title, topic, tags, body,
  source_ticket?})`, which writes `Patterns/Proposed/<Title>` (always allowed,
  whatever `wiki:write` says). Proposals are not searchable.
- An agent whose `wiki:write` scope is `allowed` (for example a librarian or
  `tech-lead`) reviews them: `list_proposed_patterns`, then `publish_pattern`
  (optionally editing title, topic or body) or `reject_pattern` with a reason.
  Both remove the proposal. If the pattern already exists, merge into it with
  `write_note` (mode replace) and reject the duplicate.
- Run notes under `agents/<handle>/` are only for durable lessons that help a
  future run on this codebase, not a log of what was done. General lessons go
  through `propose_pattern`; project-specific decisions stay in ADRs.

### Planning work

Open **Plans**, choose a project and agent, describe a goal, then **Approve & start planning**.
You can also start from **Plan with an agent** on an epic or **Generate tickets** on a
markdown PRD/SPEC. The planner uses the runner and harness key described above,
with read-only capabilities, no repo cloning/setup, and no write credentials.

Review the draft in Plans or Inbox. Edit, drop or reassign proposals, and select
which proposals or existing tickets must finish first, then
**Accept & create tickets**. Tickets remain in Backlog until you separately
**Review & dispatch** them. Planning can incur model costs; it waits in the queue
if no runner is online.

### Projects and dependencies

Open **Settings → Projects & repos** (or **Manage** beside Projects in the sidebar)
to create a project, edit its GitHub repository/default branch, or archive and restore it.
Project keys stay fixed. Archiving preserves history and requires queued/active runs
to be finished or cancelled first. Approved runs retain their repository settings.

Tickets in an epic ship together. The epic gets one shared branch,
`epic/<project key>-<epic id prefix>`, and one draft pull request from it into
the default branch. Each ticket's branch is cut from the epic branch, its PR is
stacked on the epic branch, and the agent merges it there once its local tests
pass, without waiting for GitHub checks. You review the epic as one GitHub stack and merge the epic's PR once. Tickets outside
an epic still get their own PR into the default branch.

On a ticket, use **Dependencies → Edit** to add blockers. Every blocker must be
**Done** before dispatch; In Review is insufficient. Cycles are rejected. The ticket
list's **Ready to dispatch** filter and an accepted plan's dispatch action show ready
work. Later waves become available as prerequisites finish, with human approval for
every dispatch.

### Kanban board

Open **Board** to see project tickets by status, edit a ticket in its modal,
or filter by epic to manage final acceptance criteria and the done gate.

### Move Vesper to another machine

`vesper export` writes the whole instance to one zip archive: every Postgres
table and every object in the blob store. `vesper import` loads it into another
instance. Both read `DATABASE_URL` and `BLOB_DIR`.
Export is also a button, **Settings → Backup & move → Export everything**, which
downloads the same archive from the running server. Import is only a command:
it needs an empty instance, stopped, with the same `SECRETS_KEY`.

```sh
# old machine
vesper export -o vesper.zip
# new machine: same SECRETS_KEY, empty database and blob directory, API stopped
vesper import vesper.zip
```

`-` reads or writes the archive on stdin and stdout; progress goes to stderr.

- **Same `SECRETS_KEY`.** Stored secrets are sealed with it. The archive carries
  only a fingerprint, and import refuses a different key before changing anything.
- **Import into a fresh instance.** Start only Postgres, so
  the target has no data. If it does, import refuses; `--replace` discards what
  the exported tables hold. A target that has never been migrated is migrated to
  the archive's schema version, loaded, then upgraded to the running version.
  An archive from a newer Vesper than the target is refused.
- **What moves.** Everything except machine-bound, regenerated, or large
  re-downloadable state: browser sessions and sign-in codes (people sign in
  again), runner registrations, live playgrounds, provider usage caches, and
  downloaded custom-app media (`custom_app_media` and `custom-app-media/`). Each
  excluded table and blob prefix and its reason is in
  `rust/crates/vesper-dev/src/transfer/schema.rs`.
- **Tables and buckets are discovered, not listed.** Export reads the Postgres
  catalog and the blob directory's buckets (one subdirectory each), so a table or
  bucket added later is included without touching the exporter.
- **Quiet the instance first.** The database is read in one snapshot, objects a
  moment later. Runs still in flight when you export come back as they were,
  with nobody working on them.
- The archive holds all your data, including sealed secrets. Treat it like a
  database backup; it is written with mode 0600.

## Develop

Requires Rust (stable toolchain) and Node 24+. On macOS, `make dev-infra` runs a local Postgres
17 from the relocatable bundle the app embeds (`macos/staged/postgres` if
staged, else built into `.dev/` with `scripts/bundle-postgres-darwin.sh`, which
needs nix), with data in `.dev/pgdata`.

```sh
make dev               # local Postgres + Rust API on :8000 on the host
make runner            # optional: an enrolled zero-DB runner node on the host (RUNNER_BACKEND=auto|bwrap|host, or microvm on macOS; vesper runner connect)
make build-rust-server # build release Rust server binaries (vesper, fake-harness)
make test-rust         # run Rust workspace tests
make mac-app           # auto-rebuild stale VM images, build Vesper.app, install to /Applications
make help              # everything else
```

Blobs live under `BLOB_DIR` (default `.lazyagents/blobs`, one subdirectory per
bucket). Agents run in microVMs by default (`RUNNER_BACKEND=microvm`):
each turn gets its own VM with memory and process limits (`RUNNER_MEMORY_MB`,
`RUNNER_PIDS_LIMIT`) and no mounts from your machine. The one exception is a
chat you set to run on your own machine; see
[Running chats on your own machine (host)](#running-chats-on-your-own-machine-host).

Headless Linux (CI, agent playgrounds, single-box installs) runs just
`vesper serve` against `DATABASE_URL`. With `RUNNER_BACKEND` set to `fake`
or `bwrap`, serve enrolls and attaches an in-process loopback Node Link
runner (the same one `vesper app` uses) for the seeded local workspace, so turns
run with no separate runner process; CI and playgrounds use `fake` with stand-in
harnesses (see the playground config in `AGENTS.md`). Its turns reach the API at
`RUNNER_MCP_URL` when set, otherwise at the bound port on `127.0.0.1` (so
`API_ADDR` must be a loopback or wildcard address); workspaces live under
`RUNNER_DATA_DIR/loopback-node`. With `RUNNER_BACKEND`
unset, serve is a pure control plane and turns go to enrolled `vesper runner`
nodes, which never hold `DATABASE_URL` or `SECRETS_KEY`. `microvm` is refused in
serve: use `vesper app` on one Mac, or enroll a Mac runner node. A standalone
`vesper runner` refuses to start with `RUNNER_BACKEND` unset: set
`RUNNER_BACKEND=microvm` on macOS (a Virtualization.framework microVM per run),
`RUNNER_BACKEND=bwrap` on Linux (`auto` picks it when `bwrap` is on `PATH`),
or `RUNNER_BACKEND=host` (unsandboxed, see below). `fake` is for tests and needs
`RUNNER_CLAUDE_BIN` and `RUNNER_CODEX_BIN`.

### Running chats on your own machine (host)

Chats run in a microVM by default. A chat can instead run its turns directly on
your machine ("host"), with your files, login and installed tools:

- A Space can default its chats to host, a chat can switch from its header, and a
  persona can ask on an approval card.
- A Space can be locked to never allow host.
- Only turns started by your own messages run on host. Work outside chats
  (scheduled tasks, workflows, triggers, custom apps, playgrounds) always runs in
  a microVM.
- Host turns get no Docker, services or Nix.
- In prompt mode, tool calls that change things wait for your approval, with
  "Allow in this chat" to stop asking for the rest of the chat.
- `vesper app` runs a host node named "This Mac" (workspaces under
  `<data dir>/host-node`, two turns at a time). It finds `claude`, `codex` and
  `agy` through your login shell's `PATH`; `RUNNER_CLAUDE_BIN`, `RUNNER_CODEX_BIN`
  and `RUNNER_ANTIGRAVITY_BIN` override. Set `VESPER_HOST_RUNNER=0` to turn it off.
- `vesper runner` with `RUNNER_BACKEND=host` (also at `enroll`) enrolls another
  machine as a host node. It advertises `host` and receives only host turns.

### Test environments

A repository needs no Vesper file for its tests to run in a turn. Three things
make that work, and none of them gives an agent the host's Docker socket.

**Docker, sandboxed per turn.** Each turn gets its own Docker API
(`DOCKER_HOST`), served inside the turn's VM by the guest agent.
`docker run` and Testcontainers in any language work through it, with any
image. Every container it creates is rebuilt into a sandbox: privileged mode,
added capabilities, devices, host namespaces, host paths, other runs' volumes
and the stack's networks are refused with a message; containers get Docker's
default capabilities, `no-new-privileges` and the turn's memory and process
limits; published ports listen only on the turn network's gateway, which turns
reach as `$TESTCONTAINERS_HOST_OVERRIDE` and your LAN doesn't. A turn sees and
acts on only what it created, and all of it is removed when the turn ends.
`docker compose` works too. Binds under `/workspace`
become mounts of the run's own checkout at that path; any other host path is
refused, and with host-folder workspaces a symlink out of the checkout is too.
Builds use the classic builder (`DOCKER_BUILDKIT=0` in turns): `RUN` steps run
on the turn's network with the daemon's defaults. BuildKit is refused because
its session and gRPC streams can't be inspected. Neither a build tag nor a pull
can replace a locally built image a turn didn't make, such as the agent image.
A turn can remove images its run built (`docker compose down --rmi local`), and
no others. Swarm and plugins aren't available. Ryuk is turned off
(`TESTCONTAINERS_RYUK_DISABLED`), because cleanup is the runner's job. A stack
lasts one turn; one that stays up between messages is still to come.

**Nix, without root.** The agent image ships Nix. An agent installs a missing
tool with `nix profile install nixpkgs#protobuf`; it's on `PATH` for the rest of
the run.

**A remembered recipe per repository.** On a repository's first run the runner
reads its CI workflows and compose files: GitHub Actions service containers
become services, and job variables that reach them through `localhost` are
rewritten to the service's name (Vesper's own CI gives `postgres:17-alpine`
and `TEST_DATABASE_URL=postgres://...@postgres:5432/...`). Compose files
contribute well-known backing services (databases, queues, caches, object
stores) only when CI declares none. After each turn the runner adds the Nix
packages the agent installed, and the next run installs them during setup.
Recipes are keyed by repository, so coding chats and ticket runs share them.
Settings → Runner environment lists each one, with where it came from, a JSON
editor and Forget (the next run infers it again); the API is
`/runner/test-environments`.

Services start next to every turn on an internal network of that turn's own,
reachable by `name`, and are removed when it ends. They get the turn's sandbox
with Docker's default capabilities, so official database images work as they
are. A project can still declare services on its agent override
(`services` in the override JSON); those win over the recipe and are frozen
into a run at dispatch, so an agent can't change them:

```json
[{"name": "postgres", "image": "postgres:17-alpine",
  "env": {"POSTGRES_PASSWORD": "test"},
  "healthcheck": ["CMD", "pg_isready", "-U", "postgres"],
  "expose": {"TEST_DATABASE_URL": "postgres://postgres:test@postgres:5432/postgres?sslmode=disable"}}]
```

The turn starts once every healthcheck passes (or, without one, once the
container runs), within two minutes; a service that fails to start fails the
run with its last log lines. The fake backend (below) skips services, the
Docker proxy and Nix, and says so.

Database-backed Rust tests skip without `TEST_DATABASE_URL` when you run them locally,
but fail inside a Vesper run (`LAZYAGENTS_RUN_ID`) or on CI, so "tests pass"
from an agent means they reached a database.

Claude, Codex and GitHub sign-ins are stored as the `harness:anthropic`, `harness:openai` and `git:pat`
secrets. Vesper keeps its own Codex login, because a copy of `~/.codex/auth.json`
and the original would invalidate each other when one refreshes. The `git:pat`
token is what agents need to push to `https://` repositories and to open pull
requests with `gh`; a `git:ssh` key alone doesn't cover that. A token added later
takes effect on the next turn, including in chats that already have a workspace.

Sign in from **Settings → Connections & secrets**. While a runner is online, Anthropic, OpenAI and the GitHub
token show a **Sign in** button until they're set. The runner starts the
provider's own CLI (`claude setup-token`, `codex login --device-auth` or
`gh auth login --web`) in a throwaway VM from the agent image, with no
shared folders. Settings shows the link to open and, for Codex and GitHub, the
one-time code to enter there. Claude's page shows a code that you paste back
into Settings. The runner stores the result as the usual secret, so the login
never passes through the browser. A sign-in gives up after 15 minutes, and
starting another for the same provider replaces it. To replace a key that's
already set, use **Replace**.

Upgrading from the removed `local` backend keeps your chats. A chat whose
session was there continues on Docker in a new session with its recent messages (the last 40, up to
24,000 characters in total), and says so in the chat. Its old workspace stays
with the backend that made it. Before any chat workspace is removed, unpushed
work goes to a hidden `refs/vesper/checkpoints/chat/...` ref. If that push fails the
workspace is kept, and files with nowhere to push stay on disk.

`RUNNER_BACKEND=fake` is for tests and disposable instances only (the e2e
stack, playgrounds): turns run on the host with no isolation, every harness is
a stand-in binary (`rust/bins/fake-harness`), and the runner and API refuse to
start unless `RUNNER_CLAUDE_BIN` and `RUNNER_CODEX_BIN` both name one (`RUNNER_ANTIGRAVITY_BIN`
is optional: without it Antigravity is simply unavailable; name a symlink called `agy`, which
is how the fake knows to speak agy). It needs
no provider keys, and shares download caches under `$RUNNER_DATA_DIR/cache`.
Set the same `RUNNER_BACKEND` on the API and its runners.

Coordinate before replacing existing runners that have active work. `make dev` replaces the API
listener; use it only during a coordinated maintenance window.

Rust integration tests need a Postgres they can create databases on:

```sh
TEST_DATABASE_URL=postgres://lazyagents:lazyagents@localhost:5432/lazyagents?sslmode=disable make test-rust
```

### Playgrounds

A coding chat can hand you the app it's building, running, instead of steps to
run it. The agent calls `start_playground` with the app's processes (command,
directory, port), setup commands (install, migrate, seed), routes when the UI
and API are separate processes, and optionally an OpenAPI document. Services
default to the repository's test environment and always start empty. The chat
shows a card; **Open** puts the playground beside the chat, and it goes full
screen like a canvas.

- **Preview** frames the app. Log in to it as you would anywhere: its cookies
  work in the frame.
- **API** reads the OpenAPI document the agent named (Vesper's own is
  `api/openapi.yaml`), lists its operations by tag, fills a request body from
  the schema, warns where a body doesn't match it (without stopping you sending
  it), and sends from the app's own origin with your Preview session. The log
  lines written while a request ran show under its response.
- **Logs** streams every container's output: setup, each process and each
  service.
- **Reset data** starts every service empty and runs setup again; the code is
  untouched. **Stop** removes it all; **Start again** reruns the last spec in
  the chat's current workspace.

The runner serves each playground on a port of its own on Vesper's host
(`RUNNER_PLAYGROUND_PORTS`, `8090-8094` by default; one playground
per port) and admits only a browser signed in to Vesper there: same host, so
the browser sends the Vesper session, which the runner checks and never passes
on to the app. A playground stops after `RUNNER_PLAYGROUND_IDLE_S` unused (30
minutes by default), when its chat's workspace is cleaned up, and when the
runner restarts. Its processes run in the turn's sandbox from the chat's
workspace, so they reload on the agent's edits if the app watches for changes,
but they don't get the agent's credentials, home directory or tools it
installed with Nix during the chat. The fake backend has no playgrounds.
[docs/dev/playgrounds.md](dev/playgrounds.md) has the design and its
trade-offs.

## Layout

| Path | What |
|---|---|
| `api/openapi.yaml` | REST contract. The Swift `VesperAPI` client is generated from it and Rust contract tests verify `rust/crates/vesper-http` against it. |
| `rust/bins/vesper/` | Rust server binary (`serve`, `runner`, `migrate`, `app`, `export`, `import`) |
| `rust/crates/vesper-harness/` | Claude Code, Codex and Antigravity adapters: invocation and stream parsing |
| `rust/crates/vesper-runner/` | Queue, workspaces (microVM or fake), turns, guards |
| `rust/crates/vesper-runner-runs/` | The runs/turns state machine and chat orchestration (re-exported by `vesper-runner`) |
| `rust/crates/vesper-runner-base/` | Runner store, agents, personas, chat models, policy, PR gates and codemode (re-exported by `vesper-runner`) |
| `rust/crates/vesper-microvm/` | microVM host drivers, egress proxy and caches (re-exported by `vesper-runner`) |
| `deploy/agent-base/` | The image managed runs execute in |
| `migrations/` | SQL migrations, embedded in `rust/crates/vesper-db` and applied on boot |
| `rust/crates/vesper-db/` | Postgres pool, migrations, seeding, identity and query helpers |
| `rust/crates/vesper-http/` | Axum REST API: assembles the full router, mounts `/mcp` |
| `rust/crates/vesper-http-base/` | `AppState`, SSE events, auth, sessions and middleware shared by the API route crates |
| `rust/crates/vesper-http-{knowledge,comms,runs,dev,platform}/` | The API's route groups, compiled in parallel and merged by `vesper-http` |
| `macos/` | Native Swift/AppKit/SwiftUI macOS app (`Vesper.app`), shared `VesperCore`, and offline Swift helpers (`vesper-pdf`, `vesper-matte`, `vesper-vz`) |
| `ios/` | Native SwiftUI iPhone Companion app (`VesperCompanion`), Share Extension, and Widgets |
| `assets/` | Bundled Inter & Liberation fonts (used by in-process `vesper-design` rendering and `vesper-pdf`), logo SVG, and Dusk token stylesheet |
| `deploy/` | Guest image builds (`agent-base`, `microvm`) |

Agents can continue automatically when a provider's usage or rate limit is
reached. Add an ordered list under **Usage fallbacks** in the agent definition
editor, or set `fallbacks` in the definition API:

```json
{
  "harness": "claude-code",
  "model": "your-primary-model",
  "fallbacks": [
    {"harness": "codex", "model": "your-codex-model"}
  ]
}
```

Each target requires a harness and model; optional `harness_options` apply only
to that target. Configure credentials for every harness. Targets are tried once, in order, only for provider quota/rate-limit
errors. Other errors still fail the run. The same checkout, plan and accumulated
usage are retained; the next harness starts a fresh session with the original
task, recent inputs and last assistant message. Full conversation state is not
transferred between harnesses. Existing turn/runtime guards still apply. When
all targets are exhausted the run fails, and each switch appears as a
`harness_fallback` lifecycle event. Definition changes apply to new runs.

Both harness adapters now use the same run-scoped tool policy: native tool hooks
check the frozen scopes before execution. Denied actions are blocked. Actions
requiring approval pause the run and appear in the existing approval UI; a yes
authorizes that exact tool input once, and the resumed turn retries it. Planning
runs permit context reads (including simple read-only shell commands) and block
project command execution and edits. The authenticated
policy endpoint is `POST /api/v1/agent/tool-policy` and accepts `{tool, input}`;
it requires a token bound to the running agent's run and returns `allow` or
`deny`. A policy outage blocks the tool rather than permitting it.

Codex performs an offline hook preflight before each new or resumed turn. It
checks that the generated service hook has an absolute path, can execute from
the workspace, and can reach the authenticated run policy before loading a model.
It also checks that the hook is loaded and refuses to run if another
active hook is unreviewed. Only then does it use Codex's automation hook-trust
flag. It does not disable the sandbox or shell approval policy. Like the CLI's
own tool rules, hooks provide best-effort enforcement, not isolation from a
malicious program; the microVM remains the isolation boundary. `python3` is required by both adapters and is
included in the runner image.

Antigravity has no hook-listing command to preflight with. Its turns fail closed a
different way: `agy` only runs what the deny rules, the allow rules for Vesper's own
tools and the policy hook leave it, so a hook that doesn't load leaves a turn able
to do (almost) nothing. Both layers were verified against agy 1.5.8: the deny
rules hold even when the hook approves. See [contracts/antigravity.md](contracts/antigravity.md)
and its decision record [contracts/ADR-antigravity.md](contracts/ADR-antigravity.md),
including what still needs a real Gemini key to settle (image generation).

### Antigravity

Antigravity (`agy`) runs on a **Gemini API key**, stored as `harness:google`. Google's
terms don't let a tool extract or store the OAuth login `agy` keeps, so Vesper never
reads it: there is no plan login and no sign-in button, and the Welcome Wizard shows a
key field only. The agent image installs `agy` at build time from its pinned
release tarball and SHA-512 checksum (`AGY_RELEASE`, `AGY_SHA512_AMD64`,
`AGY_SHA512_ARM64`; set `--build-arg INSTALL_ANTIGRAVITY=false` to leave it out).
It reports tokens but no cost and no plan allowance, so its runs show an unknown cost
and the activity orb shows "Usage unknown". It is an image engine like Codex:
**Settings → Image engine** picks Codex, Antigravity or Auto, a persona can override
it, and a workflow image step can name one.

Repository-authorized Codex turns use a workspace permission profile that also
allows writes to `.git`, so staging and committing work headlessly. Planning
and runs without repository write authorization retain their sandbox settings.
Local macOS runners append Homebrew's binary directories to PATH so installed
tools such as `gh` are available even when launched from a desktop application.

Skills use native discovery on both CLIs: `.claude/skills/<name>/SKILL.md` for
Claude Code and `.agents/skills/<name>/SKILL.md` for Codex. Generated skill files
are excluded from git. Cross-harness fallbacks include a bounded transcript of
recent messages, tool calls and outcomes, and approval decisions; CLI-private
session files and internal reasoning are not portable.

Cost displays distinguish known, unknown and partially priced totals instead of
showing unpriced usage as free. Native reported costs take precedence when
available. Codex prices tokens using the built-in model table or the optional
`RUNNER_MODEL_PRICES` JSON object, keyed by exact model id. Each entry must include
nonnegative `input_per_million`, `cached_input_per_million`, and
`output_per_million` USD rates. Supply your provider's applicable rates; no price
is inferred for an unknown model. Aggregates identify windows containing
unpriced runs. The migration also marks older unpriced turns as unknown/partial.

**Runs → Highlights** summarizes routing across your own persona chats. Filter by
project, UTC date range, replying persona, or Auto effort only. It shows requested
and actual effort, model usage, reasons effort was raised, and average turn time
(including tools, excluding queue time). Each turn counts once on its first reply's
UTC date. Legacy replies without turn metadata count individually as unclassified;
unknown persona, model and effort remain explicit. Model usage does not identify
whether the model was selected automatically. Unlike Costs, Highlights excludes
other people's chats and non-chat runs.

Codex session-total token counters are normalized to per-turn deltas on resume,
so resumed turns do not bill earlier usage twice. The migration repairs older
turns where recorded lifecycle events identify the Codex session; original usage
JSON is retained on those turns for audit.

## Workflows

A workflow is a fixed graph of steps that Vesper runs for you. Build one under **Workflows** by dragging nodes on the canvas, or describe it in the box at the bottom of the canvas: a persona proposes edits, previewed on the canvas until you apply them. Publishing freezes a version; runs in flight keep the version they started with.

Node types are a trigger, **Enrich prompt**, **Agent step** (read-only; a step that reads the web can't read the workspace), **Human gate** and the outputs **Add to wiki**, **Add to library**, **Create ticket** and **Post to chat**. Wiki writes need a gate before them. "Request changes" at a gate re-runs an earlier step as a new attempt, so the graph never loops.

An agent step with **Generate images** on makes pictures. It always runs on Codex, whatever harness the chat uses, as its own persona or else the chat's, which must be allowed to generate images. It can make up to 4 per attempt and fails, with the reason, if it makes none. Later agent steps see the images directly (on Claude Code or Codex), and a step that makes none passes on what it received, so a text-only check can sit between the image and its gate. Gates show them, and every attempt stays in the run view. **Post to chat** shows the image inline and **Add to library** saves it as an image. **Add to wiki** and **Create ticket** are text only and leave images out.

Start one from a chat with `/workflow`, or ask for it in your own words: the persona recognizes a published workflow from its name and description and offers a card to confirm. Nothing runs until you confirm. Open gates appear above the message box and in the Inbox.
