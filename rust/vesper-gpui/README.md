# Vesper GPUI desktop development build

This standalone Cargo workspace runs alongside the SwiftUI clients. Launch it
with offline samples, an existing Vesper server or a disposable authenticated
server. The disposable server uses the repository’s fake harness for scripted
replies. It needs no provider account or installed Vesper data.

The [feasibility report](FEASIBILITY.md) records the initial prototype.

## Build on macOS

Use Rust 1.100 or newer. The repository's 1.99.1 pin predates the
`trim_prefix` API used by gpui-macros 0.3.0. With rustup, select stable
for these commands only. Start at the repository root.

```sh
cd rust/vesper-gpui
cargo +stable build --locked
cargo +stable run --locked
```

This opens the offline shell. File drops insert names only in this mode.
Closing the window discards drafts, saved pages and scratch notes.

## Connect to an existing server

Choose **Connect to Vesper** from the sidebar, enter the server origin
(HTTPS or loopback HTTP), choose **Sign in**, then **Open browser**. Approve
the device in the browser. Authentication and drafts live in memory until
the client quits. An offline draft stays separate from the new server chat.
The GPUI client starts no local backend and does not import SwiftUI settings.

**Connected actions affect the chosen server.** Messages, approvals, uploads,
space edits and deletions use the account that approved the connection. Use
the disposable server below to evaluate destructive actions or test credentials.

- Open **Spaces** for the directory. Select a space to see its overview, chat
  history, tasks, branches, shared context, sources, memory and settings. Use
  the overview composer to write directly in a space. Switching spaces
  preserves each draft. **New chat** opens a separate conversation using
  the space defaults.
- In Chat, Return sends and Shift-Return inserts a newline. File drops stage
  up to five files for upload on send. The sidebar filters local titles.
  **Search messages** sends the query to the server. Select a result to
  open its chat and load older pages until the message is visible.
- Type `@` to select context or mention a persona and `/` to find prompts
  and skills. Review any inserted text or attached context before sending.
- Use the inspector for turn activity, diffs, visual captures, trace, push
  review, goals, outline, threads and context. Access grants require explicit
  confirmation. Desktop connector tools on macOS also require local device
  authentication through the signed development bundle.
- The Mac bundle includes on-device dictation when built with the macOS 26
  SDK. It requires an installed speech language and microphone permission.
  Ordinary dictation inserts text into the draft. Read-aloud uses local
  speech synthesis. The waveform opens a separate Live Voice confirmation.
  If enabled, it automatically sends each utterance to the connected chat
  and listens again after a reply. Stop ends the session. Leaving the chat
  or switching away from the app also stops capture.

## Run a live test chat

Use Python 3 and PostgreSQL 17 with `initdb` and `pg_ctl` on PATH and
`pg_trgm` available. On a Mac with Nix, `nix shell nixpkgs#postgresql_17`
provides the PostgreSQL tools. From the repository root, use the default
Cargo target directories for both workspaces.

```sh
CARGO_PROFILE_DEV_DEBUG=0 cargo +stable build --locked --manifest-path rust/Cargo.toml \
  -p vesper --bin vesper -p fake-harness --bin fake-harness
cd rust/vesper-gpui
cargo +stable build --locked --features snapshots
python3 demo.py
```

1. Wait for **Connected · scripted replies** in the first tab. Send
   `persona: Atlas` as the first message. Watch the streamed Markdown and code.
2. Approve the request. Check that the server records the decision and Atlas
   joins. For the other path, close the window, start a fresh demo and decline.
3. Open **Review planner**. Change the project name and sliders. Return to
   the composer, scroll the transcript and switch tabs. The planner is
   bundled HTML, available in the first tab on macOS.
4. Close the window to stop the server, stop PostgreSQL and remove the
   temporary data. Each new chat tab uses the same authenticated connection. A server chat
   is created only on its first send. Knowledge remains an offline scratchpad.

The launcher binds the API and database to loopback on temporary ports.
It verifies HTTP 401 without a session, redeems a one-time sign-in code,
creates a temporary persona and space, then passes only the session token to
the client through stdin. The shared client creates the chat and owns the
HTTP and SSE connections. The demo starts a fresh database every time.
The client requests the first page of chats for Desktop Lab and fetches each
transcript on first selection. If a turn is already active, the composer waits
for settlement. The multi-chat check launches a second client after closing
the first, against the same temporary database, and checks both transcripts.
This does not restore unsent drafts or the window layout across launches.

## Reproduce the checks

From this directory, with the server and fake harness built as above, run the
following. Each decision check starts its own disposable server. The automated
checks drive the same send and decision handlers as the buttons.

```sh
cargo +stable fmt --check
cargo +stable test --locked --features snapshots
cargo +stable clippy --locked --all-targets --features snapshots -- -D warnings
cargo +stable build --locked --features snapshots
python3 demo.py --smoke
VESPER_GPUI_NARROW=1 python3 demo.py --decline
python3 demo.py --multi
python3 demo.py --interrupt
python3 demo.py --spaces
python3 demo.py --workflows
target/debug/vesper-gpui --web-check
VESPER_GPUI_SNAPSHOT=target/desktop.png target/debug/vesper-gpui
VESPER_GPUI_NARROW=1 VESPER_GPUI_SNAPSHOT=target/narrow.png target/debug/vesper-gpui
```

The interruption check queues and removes a follow-up, steers a running
turn, stops it and checks draft retention. The workflow check exercises
browser-link approval, upload, chat editing, bookmark, fork, retry, archive
and restore, message search, all nine inspector panels and a space's settings
and resources. A second client renames a chat while the first holds a draft.
The Spaces check edits, completes and reopens a task, starts a linked chat,
moves it out and deletes the temporary chat and space. Both checks use fresh
servers. The workflow check writes captures under the ignored `target/` directory.

The live checks save GPUI scenes in `target/stream.png`, `target/approval.png`
and `target/approved.png` or `target/declined.png`. Copy them between runs to
compare sizes. The Metal scene omits system traffic lights, window shadow
and native overlays. The separate macOS WebKit check saves
`target/planner.tiff` directly from WebKit.

For the shared Rust client, run `cargo +stable test --locked --manifest-path ../Cargo.toml -p vesper-app-core`.
The demo and capture checks require a graphical session. Linux builds and
native window behavior remain unverified.

## Side-by-side Mac development

Run `./scripts/build-macos.sh` from this directory. Open
`target/dev/Vesper GPUI.app` to use the offline client. The script signs the
local build ad hoc and verifies it. Pass `--features snapshots` to enable the
test-only capture and demo checks. Rebuild without that flag for daily use.

The development bundle uses `dev.vesper.gpui.local`. It stays inside the
ignored target tree and registers no URL handlers, updater or login items.
The app keeps its current drafts and connections in memory. It neither starts
the shipping service nor reads the installed client's profile. The demo script
uses its own temporary server and database.

## Compare the Mac conversation layout

Run `./scripts/compare-macos.sh` from this directory on the Mac host. It
builds the Swift test fixture in a temporary store and launches the signed
GPUI capture build. The six pairs in `target/comparison` cover compact and
standard tab widths at 1280, 860 and 760 points. They use the conversation
from `ChatComposerLayoutTests.wholeWindow`, including the long title. The
Swift side captures AppKit chrome. The GPUI scene omits system traffic
lights. Both fixtures include the pull request, canvas count, suggested
prompts and model controls. The second tab is a scratch note in GPUI.

The sidebar filters in-memory pages. Command-K searches those pages, Return
opens the first match in the current tab and Escape dismisses search. The
bookmark button keeps a page in Saved pages for this session. Command-T opens
a new tab, Command-Shift-T duplicates the current page, Command-W closes a
tab and Command-Option-T reopens it. Tabs have independent history. Two tabs
on the same page share a draft and scroll position.
