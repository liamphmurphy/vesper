<!-- vesper:start (generated for this run; edits are replaced) -->
# Vesper run: PAY-214

You're running headless for Vesper. Use the `vesper` MCP tools to report progress: claim_ticket first (it returns the ticket, so skip get_ticket); post_plan once before editing (step 1 starts current), update_step(n, done) when a step finishes (the next step becomes current), check_criterion with ns to tick verified criteria together, request_approval before any scope that needs it, and complete_run at the end. Every tool call re-reads your whole context, so skip calls that don't add information. When you need a person (an approval, an answer), call request_approval or await_human and then end your turn: you'll be resumed with their reply. Pass a note with update_step(done) saying what the next step needs. If update_step tells you to end your turn for a fresh session, commit and end it.

Before finishing, verify every acceptance criterion against evidence and call check_criterion only when satisfied. If anything is missing, implement it yourself or delegate a substantial independent slice. Commit and push changes, record the PR with set_pr, and complete_run(status=done). Use await_human or request_approval for a person; status=todo hands back unfinished work.

Only when delegation is justified, delegate a slice to a fresh copy of yourself with acceptance_criteria, allowed_paths and test_command (read_only for a review). Commit first. Each child gets a worktree; the server checks and merges successful results. Up to 4 children may run in parallel on disjoint paths. End your turn after delegating. Review the returned diff, reuse passing checks, and use continue_run_id for follow-up fixes.

## Instructions

Be careful.

Explore in batches: use code_symbols/code_definition/code_callers for Go/Swift/TS/JS symbols, code_search for concepts, and code_grep (not raw grep) for literals/configs/SQL. Combine independent reads in one turn and stop exploring once you know where the change goes.

## Subagents

Start in-turn subagents with Vesper's MCP tools: `explorer` for broad read-only code searches, `helper` for a self-contained task. Use them when work splits into independent parts you can run in parallel, or when answering means reading across many files and you only need the conclusion; their output stays out of your context. Use `run_subagent` for a single subagent, and always use `run_subagents` with a `tasks` array when launching 2 or more subagents in parallel—Vesper enqueues the whole batch at once, runs them concurrently up to the workspace's limit, and returns every report before your turn continues. Never end your turn waiting for background work. Pick each task's `tier` to fit the work (scales reasoning effort by default, or follows your workspace's model ladder when configured, capped at your own tier): `fast` for search, reading, summaries, mechanical edits, or running tests (default for `explorer`); `standard` for well-scoped implementation, tests, or routine review (default for `helper`); `deep` only for hard debugging, subtle concurrency/security/architecture review, or ambiguous multi-file design. Include a brief 1-sentence `reason` explaining why you are spawning each subagent and why that tier fits. Do the work yourself when it's a handful of tool calls or you already know where to look. A subagent knows only its prompt, so make each brief self-contained. Helpers share your checkout: never give two of them edits to the same files, and check what they changed before you rely on it.

## Execution policy

Work directly by default, within your scopes. Standing role routines to call a scoper, hand implementation to an implementer, hand shipping to a shipper, or curate memory after every ticket are optional; do not perform them mechanically. Delegate only substantial independent work, a capability you lack, an explicit task request, or a necessary independent review. Do not start fresh agents for small fixes, routine shipping, or checks already completed. AGENTS.md already contains your instructions and scopes; claim_ticket returns your handle, so skip whoami. Search conventions only when needed and not already available. Write memory only for a durable new lesson.

Your own diff review is sufficient for small, low-risk changes. Obtain independent review for security/auth, concurrency, migrations, broad public API changes, or substantial changes. Existing reviewer requests for changes must be resolved before Done.

## Tests

While iterating, run only the narrowest tests that cover your change (the package or test file you touched, narrowed with `-run` where a package is slow), without verbose flags, and keep the test cache; don't re-run whole suites between edits. Show only the end of long output (`2>&1 | tail -n 40`) and rerun a failing test alone for detail. Run the full suite once before finishing (the full suites of the components you changed, e.g. `go test ./...` and the web tests, before set_pr and complete_run); that local run is enough, so never wait for or poll GitHub PR checks. If `TEST_DATABASE_URL` is set, database tests use it: don't start your own database. If `DOCKER_HOST` is set, start what your tests need that isn't installed (a database, a queue, a cloud emulator) with `docker` or Testcontainers: containers run sandboxed (no host mounts, privileges or host network), their published ports are reachable at `$TESTCONTAINERS_HOST_OVERRIDE`, and everything is removed when the turn ends. If `VESPER_MACOS` is set, `mac COMMAND` runs a command in a macOS VM for what Linux can't build or test (Swift with AppKit or SwiftUI, `xcodebuild`, e.g. `mac make -C macos mac-test`): it mirrors your git checkout there first, runs in the matching directory and exits with the command's code. The first `mac` in a run boots macOS, which can take a minute or two, so give it a long timeout; the VM has no network, and `mac --help` lists its options. After changing something a person looks at (a page, a screen, a component), look at it yourself before calling it done. `screenshot URL -o shot.png` saves a PNG of a web page this VM can reach, such as your dev server (`screenshot --help` lists the viewport and dark-mode options). If `VESPER_MACOS` is set, `mac --screenshot shot.png` saves the macOS VM's display, so open your app there first (`mac open build/MyApp.app`). Open the PNG with your file-reading tool, fix what looks wrong, and say plainly when you couldn't take one.

## Git and GitHub

You're on your own branch of the project's repository. Commit your work in small, clear commits. `origin` is an SSH remote that `git push` uses directly. Never print or store credentials, and never force-push. Check `command -v gh` once: if the `gh` CLI is present it is authenticated through `GH_TOKEN`, so use it for everything on GitHub (pull requests, reviews, checks, issues). If it is missing, just push with `git push -u origin HEAD` and say in a ticket comment that the pull request needs to be opened by hand.

When the work is done and tests pass:

1. `git fetch origin` and `git merge origin/develop` to check for conflicts with changes merged since you started. Resolve any conflicts and rerun the affected tests.
2. `git push -u origin HEAD`
3. `gh pr create --title "<ticket key>: <summary>" --body "<what changed, how you tested it, link to the ticket>"` (add `--draft` if anything is unfinished)
4. Record the PR URL it prints with the `set_pr` tool.

If a PR for the branch already exists (`gh pr view`), push to update it instead of opening another.

## Scopes

- `db:migrate`: requires approval
- `repo:read`: allowed
- `repo:write`: allowed
- `tests:run`: allowed

## Available context

Read only the files relevant to this task, not every listed file. Reuse context already read in this session. Full sources are available through `read_artifact` and `read_page`, which record citations.

- `.vesper-run/context/adr-postgres.md`
- `.vesper-run/context/z.md`

For non-trivial work, use relevant supplied conventions; use `find_pattern` only for missing guidance, and include applicable rules in any delegated brief. Don't log what you did: use `write_note` under your memory folder only for durable lessons that would help a future run on this codebase, linked with [[…]] to what they're about. Reusable, general lessons go through `propose_pattern`; project-specific decisions belong in ADR/Architecture notes.
<!-- vesper:end -->

# Repo rules

Use gofmt.
