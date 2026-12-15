# Vesper GPUI desktop prototype

This standalone Cargo workspace runs alongside the SwiftUI clients. Launch it
with in-memory samples or a disposable authenticated Vesper server. The server
uses the repository's fake harness for scripted replies. No provider accounts,
installed Vesper data or production credentials are needed.

See [the feasibility report](FEASIBILITY.md) for results and limitations.

## Build on macOS

Use Rust 1.100 or newer. The repository's 1.99.1 pin predates the
`trim_prefix` API used by gpui-macros 0.3.0. With rustup, select stable
for these commands only. Start at the repository root.

```sh
cd rust/vesper-gpui
cargo +stable build --locked
cargo +stable run --locked
```

This opens the offline shell. Switch between the composer and Knowledge,
edit text, and try Back, Forward, search and the inspector. The plus button
opens another local tab. Dropping a file into the composer inserts only its
name. The prototype never opens the dropped file. Closing the window
discards drafts and notes.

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
target/debug/vesper-gpui --web-check
VESPER_GPUI_SNAPSHOT=target/desktop.png target/debug/vesper-gpui
VESPER_GPUI_NARROW=1 VESPER_GPUI_SNAPSHOT=target/narrow.png target/debug/vesper-gpui
```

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
lights and still lacks the Swift fixture's PR card, canvas controls, suggested
prompts and model selectors. The second tab is a scratch note in GPUI.

The sidebar filters in-memory pages. Command-K searches those pages, Return
opens the first match in the current tab and Escape dismisses search. The
bookmark button keeps a page in Saved pages for this session. Command-T opens
a new tab, Command-Shift-T duplicates the current page, Command-W closes a
tab and Command-Option-T reopens it. Tabs have independent history. Two tabs
on the same page share a draft and scroll position.
