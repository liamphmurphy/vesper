# Vesper GPUI desktop

Use the [desktop design standard](DESIGN.md) for every surface, including the native capture and connected preview checks.

The Mac release bundles this executable as Vesper with a private VesperHost
helper. See [Mac builds and upgrade checks](../../docs/dev/native-mac-app.md)
for packaging and isolated tests. In the desktop, ⌘-click a chat or internal
destination to open it in a new tab. Use ⌘Return on a Knowledge link or
the selected search result. Inline media keeps its source in the document.

On [Wayland Linux](../../docs/dev/linux-desktop.md) use Ctrl+K for global search, Ctrl+Shift+K for the current view and
Ctrl+Alt+Shift+H/J/K/L to focus a pane. See Settings → Shortcuts for more.

## Standalone development build

The development app has its own identity, storage and login. Launch it
with offline samples, an existing Vesper server or a disposable authenticated
server. The disposable server uses the repository’s fake harness for scripted
replies. It needs no provider account or installed Vesper data.

Use the [SwiftUI comparison](PARITY.md) to see what you can try, remaining
differences and verification limits. The [feasibility report](FEASIBILITY.md)
records the initial prototype.

Open global search with ⌘K from any app, including Knowledge. Use ⇧⌘K for
the current view, ⌘F for loaded text or list items and ⌥⌘F for chat message
search. In Knowledge, ⌘O opens the note switcher. Split right with ⌘D or down with
⇧⌘D. Use Control-Command and H, J, K or L to focus a pane. ⌘P opens a
print preview for chats, Knowledge pages and artifacts in the Mac bundle. It
shows in the PDF viewer with **Print…** and **Save copy…**, and **‹ Back**
returns to the page you printed.

## Build on macOS

The app needs Rust 1.100 or newer (gpui-macros 0.3.0 uses `trim_prefix`).
rustup picks up the repository's `rust-toolchain.toml` pin, so no override is
needed. Start at the repository root.

```sh
cd rust/vesper-gpui
cargo build --locked
cargo run --locked
```

The first launch opens local samples. File drops insert names only in this mode.
On macOS the local scratch workspace is separate from any server account.

## Connect to an existing server

Choose **Connect to Vesper** from the sidebar, enter the server origin
(HTTPS or loopback HTTP), choose **Sign in**, then **Open browser**. Approve
the device in the browser. On macOS the next launch reconnects automatically.
This standalone build starts no backend and does not import SwiftUI settings.

The standalone Mac build keeps its login and workspace encryption key in separate
Keychain entries under `dev.vesper.gpui.local`. Window geometry and encrypted
workspace files live under `~/Library/Application Support/dev.vesper.gpui.local`.
Server origin and verified user ID select the workspace. Tabs, history, saved
pages, unsent messages, Space drafts and the current Knowledge document return
after sign-in. File selections store paths. Voice consent, temporary chats,
pending actions and transcripts are excluded. Recovered edits stay unsent.

Use **Sign out…** in Chats to forget the local credential and quit. This retains
encrypted drafts for the next sign-in to that account. It does not revoke the
session on the server. The app uses Keychain on macOS and Secret Service on Linux. If the vault is
unavailable, a warning explains that the remote session stays in memory.
A cold launch needs a connection to verify the account before restoring it.
An open workspace retains edits while reconnecting. Snapshot builds and demos
bypass the regular startup profile.

**Connected actions affect the chosen server.** Messages, approvals, uploads,
space edits and deletions use the account that approved the connection. Use
the disposable server below to evaluate destructive actions or test credentials.

- Open **Spaces** and select a space. **Overview** groups decisions that
  need your attention, work in progress and pinned results. Send from the
  composer on **Overview** or **Chats** to start a conversation in that space.
  Both tabs share a draft, and switching spaces preserves each space’s draft.
- In Chat, Return sends and Shift-Return inserts a newline. File drops stage
  up to five files for upload on send. The sidebar filters local titles.
  **Search messages** sends the query to the server. Select a result to
  open its chat and load older pages until the message is visible.
- Choose **Results** in the chat header or open **Outline** and switch
  from **Messages** to **Results**. Select a result to jump to its reply.
  In a space chat, pin it below the reply and reopen it from **Overview**.
  Use **Load earlier replies** to include older results.
- Click the model name to choose a model and its supported reasoning effort.
  Auto clears the draft override. A model switch keeps a compatible effort.
  The waveform stays in place while typing. Live Voice requires an idle chat
  with an empty draft and no outstanding permission requests.
- If a permission list fails to load, Chat retries the read once. Hover over
  the amber icon in the header to see which list failed and click to retry.
  Decisions require an explicit action.
- Follow progress in the live work log. Expand a chapter and select a step
  to inspect its details. Once the answer arrives, click the summary above
  it to reopen the log.
- Review the exact version in a `mockup` card. Superseded versions are
  read-only. Changes require a note and both decisions require confirmation.
- On macOS, assistant `app` and `html-app` fences and HTML attachments up
  to 1 MiB use an isolated offline WebKit preview. Scripts and styles must
  be self-contained. Ordinary `html` code blocks remain source code.
- The experimental Linux preview requires util-linux at /usr/bin/unshare,
  /usr/bin/python3 with PyQt6, QtTest and Qt WebEngine, and permission to
  create unprivileged user and network namespaces. Only self-contained
  generated apps can use it. If isolation or rendering fails, use Retry
  or Source in the reply. Keep the Chromium sandbox enabled.
- Inspect a rich block with **Source**, expand individual command outputs
  in run cards, or switch charts to their data view. Map previews are offline
  diagrams. Comparison and annotation previews require an explicit load
  from the connected server. External media links open separately.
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

## Home, Mission Control and Library

Fresh sign-ins open **Home**. Returning accounts restore their tabs. Use the
house in the sidebar to pick a persona and repository, start a chat, switch
between All, Personal and Engineering, or check the agenda and reminders.
Home and Chat keep separate drafts. Home also lists Saved pages, spaces and
custom apps. On macOS, open a custom app from its card to start an isolated
WebKit session. Review each request for access before approving it.

Home also opens Calendar, Scheduled tasks, Reports, Recorder, Learn, Eval
Studio, HTTP Client, Desktops, Artifacts and Canvas.

In **Calendar**, switch between **Week** and **Agenda** while reviewing a
meeting move. **Preview free time** selects another slot on your calendar
without changing the event. Suggestions use half-hour starts between 9 AM
and 5 PM local time on the proposed day. Confirm the move to apply it.
**Undo move** checks that the event is unchanged and the original slot is
still free. Recurring meetings, all-day events and changes to other fields
use the full **Proposals** review.

Choose **Artifacts** to filter by title, summary, type or display ID.
Choose **Canvas** to browse the 100 most recently changed canvases or start
a text canvas. Edit Markdown or SVG, preview your draft, then choose **Save
version** or press ⌘S. **History** lets you review an older version and save
it as a new one. **Export** writes the current draft. Open decks and designs
in their visual editors from Canvas or Knowledge.

Starting a task or evaluation, sending HTTP requests, accepting proposals,
saving a recording or controlling a desktop can affect the connected server.
Closing a console disconnects the viewer and leaves the guest running.

With the macOS 26 SDK, Recorder can capture up to an hour of microphone
audio. Including system audio requires a separate choice and permission.
Scratchpad notes disappear when the dialog closes. Choose Finish to review
or Discard to cancel. Transcription requires an installed speech model.
Speaker labels apply to the microphone and system channels. Save explicitly
to upload audio and the available transcript. Review extracted commitments
individually before saving them to the Meetings list.
Use the arrow keys to move through a presentation and Escape to leave it.
PNG and JPEG assets load from the connected canvas. Export waits for
the images to be available. The client limits downloads to 128 images,
64 MB per document and 24 megapixels per image.

Open **Mission Control** with ⌘0 or use the inbox tray in the toolbar.
Use J/K to move and Return to open an item. Where available, A and D request
approval or denial, E marks an inbox entry done and U requests a mail undo.
Review the confirmation before deciding. Clear All applies to the filtered
queue. Restore inbox and Restore mail appear when the server returns IDs
for those operations. Other decisions can have permanent effects.

**Library** separates Yours from From spaces. Recents groups your mixed media by
local day. Choose a kind, switch between grid and list, filter or sort the loaded
items and use Show more to fetch another page. Use Command-click or Shift-click
for file selection. Uploads are limited to 25 MiB and downloads to 64 MiB.
Open items for previews, image references, links and Reader highlights. In
Fridge, choose a persona to save a moment. Space documents are read-only here.
Open notes in Knowledge to edit them.

Use the filmstrip or arrow keys to browse the current results. Open Details for
the source chat, properties, rename and download actions. Images open at Fit
with zoom and full-screen controls. PDFs open in place with page navigation.
On macOS, selecting a video or audio tile starts playback in Library. Arriving
from a chat leaves it paused. Open in viewer opens PDFs in the PDF viewer on
every platform, where highlights, margin notes and **Flashcard…** sync to your
reading progress. **Save copy…** keeps the original file and **Print…** opens the
system print dialog (on Linux, the document viewer). Highlights stay in Vesper
and aren't written into saved copies. On macOS, audio and video still open in
the separate AVKit viewer. Select files and use **Save copies…** to export them,
or **Quick Look** on macOS to preview them.

## Engineering and Settings

Open **Workflows**, **PR Workbench** or **War Room** from the Home sidebar
or the View menu. Connected edits go to your server and are visible to other
clients using the same account.

- **Workflows** lets you drag nodes, connect steps, validate a draft, publish
  a version, schedule runs and inspect live gates. Select a step before
  adding its successor. Advanced step options use JSON. New event triggers
  start paused. Scheduled runs are enabled when you save the schedule.
- **PR Workbench** groups your GitHub queue by review status. Paste a GitHub
  PR URL in the filter to open a specific review. Pick a file in risk order,
  switch between unified and split views, or click a line to draft a comment. Check the diff again if the head changes. Submitting a
  review or merging requires confirmation. A thread reply posts directly
  when you click **Post reply**.
- **War Room** collects independent opinions from two to six panelists.
  Pick personas or add temporary guests. Inspect the synthesis, record
  the decision, and return to the ledger for outcomes and calibration.

Open **Settings** with ⌘, or from the app menu. Search the sidebar for a
section. Chat text and avatar sizes, width, contrast, reduced motion and
badge preferences belong to the GPUI profile. Server settings such as personas, templates,
connectors and repository policies are shared. Secret inputs are masked and
excluded from saved drafts. Settings opens in a tab and the app uses a dark
palette. The bundled Mac app also exposes native server controls, backup
import and export, pairing, updates and local VM management through VesperHost.
Check individual system preferences and editor integrations separately.

## Run a live test chat

Use Python 3 and PostgreSQL 17 with `initdb` and `pg_ctl` on PATH and
`pg_trgm` available. On a Mac with Nix, `nix shell nixpkgs#postgresql_17`
provides the PostgreSQL tools. From the repository root, use the default
Cargo target directories for both workspaces.

```sh
CARGO_PROFILE_DEV_DEBUG=0 cargo build --locked --manifest-path rust/Cargo.toml \
  -p vesper --bin vesper -p fake-harness --bin fake-harness
cd rust/vesper-gpui
cargo build --locked --features snapshots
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
   is created only on its first send. Knowledge uses the same disposable account.

The launcher binds the API and database to loopback on temporary ports.
It verifies HTTP 401 without a session, redeems a one-time sign-in code,
creates a temporary persona and space, then passes only the session token to
the client through stdin. The shared client creates the chat and owns the
HTTP and SSE connections. The demo starts a fresh database every time.
The client requests the first page of chats for Desktop Lab and fetches each
transcript on first selection. If a turn is already active, the composer waits
for settlement. The multi-chat check launches a second client after closing
the first, against the same temporary database, and checks both transcripts.
Use the separate Knowledge check below to exercise encrypted draft recovery.

## Knowledge

Open the book in the sidebar while connected. Use the folder tree, Home,
Today, Quick capture or All Notes. Command-O opens the page switcher. The
ellipsis menu imports a new Markdown document, exports the current buffer,
attaches files and opens the graph. Command-click a wiki link in the editor
or click it in preview. Headings and block anchors work across documents.

Knowledge and Library images and PDFs appear at the embed in the editor,
split view and preview. Page through PDFs with the arrows on the card.
The Mac bundle uses PDFKit and can open the full viewer from the card.
Linux inline PDFs require the Poppler tools `pdfinfo` and `pdftoppm`.
Only server-resolved content is fetched. The attachment bar still offers downloads.

The editor keeps Markdown markers visible while typing. Use split view or
preview for rendered text, task lists, tables and supported embeds. Command-F
finds text and Command-S saves immediately. Automatic saves use the version
you edited. A competing revision pauses autosave and offers comparison,
copying, saving a separate page or an explicit choice of version.

The inspector contains links, properties, queries, version history and
persona reviews. History compares the first 5,000 characters and restores
the full version. The graph and Connections use the server network. Bases
support tables and scalar edits. Dedicated canvas, slide and sheet editors,
folder synchronization and printing are outside this build.

## Reproduce the checks

From this directory, with the server and fake harness built as above, run the
following. Each decision check starts its own disposable server. The automated
checks drive the same send and decision handlers as the buttons.

```sh
cargo fmt --check
cargo test --locked --features snapshots
cargo clippy --locked --all-targets --features snapshots -- -D warnings
cargo build --locked --features snapshots
python3 demo.py --smoke
VESPER_GPUI_NARROW=1 python3 demo.py --decline
python3 demo.py --multi
python3 demo.py --interrupt
python3 demo.py --spaces
python3 demo.py --workflows
python3 demo.py --pages
python3 demo.py --engineering
python3 demo.py --destinations
python3 scripts/check-parity.py
python3 demo.py --knowledge
VESPER_GPUI_NARROW=1 python3 demo.py --knowledge
target/debug/vesper-gpui --web-check
VESPER_GPUI_SNAPSHOT=target/desktop.png target/debug/vesper-gpui
VESPER_GPUI_NARROW=1 VESPER_GPUI_SNAPSHOT=target/narrow.png target/debug/vesper-gpui
```

The destinations check exercises the additional Home tools with temporary
accounts, synthetic audio, versioned documents and local fixtures. It
does not start a VM, capture a microphone or send external HTTP requests.

The engineering check publishes a workflow, opens the unconfigured GitHub
queue, records a decision, creates a persona and prompt template, and opens
all 26 settings sections. It uses a disposable account. GitHub submission,
merges and external provider credentials need separate integration testing.

The pages check sends a chat from Home, fetches the Mission Control queues
and exercises Library uploads, previews, rename, removal, image references
and Fridge moments on a disposable server. It uses this README and a generated
PNG. To inspect a rich reply or the open model picker with the snapshot build,
run these from this directory. The fixtures use local sample data.

```sh
cargo build --locked --features snapshots
VESPER_GPUI_REFERENCE=tall VESPER_GPUI_CARD=run VESPER_GPUI_SNAPSHOT=target/run.png target/debug/vesper-gpui
VESPER_GPUI_REFERENCE=760 VESPER_GPUI_PICKER=1 VESPER_GPUI_SNAPSHOT=target/picker.png target/debug/vesper-gpui
```

Run `./scripts/knowledge-reference.sh` and `./scripts/compare-pages.sh`
on macOS to compare the native and GPUI fixtures in `target/comparison`.
The latter requires the debug build with snapshots enabled.

The Knowledge check uses two client processes, one disposable server and a
temporary state directory. It covers version-checked writes, an intervening
edit, a conflicting write, draft recovery, expired login, a version comparison
and server read-back. Screenshots are written as `target/kn-*.png`.
On a Mac with an unlocked Keychain, `cargo test --locked
isolated_keychain_round_trip -- --ignored` tests sign-in storage with a unique
temporary service and removes its test entries.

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

For the shared Rust client, run `cargo test --locked --manifest-path ../Cargo.toml -p vesper-app-core`.
The demo and capture checks require a graphical session. The [Linux smoke test](../../linux/tests/wayland_smoke_test.sh) starts its own headless Wayland compositor.

## Side-by-side Mac development

Run `./scripts/build-macos.sh` from this directory. Open
`target/dev/Vesper GPUI.app` for daily use. The script builds the optimized
release executable, signs the local app ad hoc and verifies it. Pass
`--features snapshots` to build a separate test app under `target/snapshots`
with the capture and demo checks enabled.

The development bundle uses `dev.vesper.gpui.local`. It stays inside the
ignored target tree and registers no URL handlers, updater or login items.
The app leaves the shipping service and installed client’s profile alone. The demo script
uses its own temporary server and database.

## Measure scrolling

Run the following from this directory with a foreground Mac desktop session.
Keep the window visible and the machine idle for consistent comparisons.

```sh
cargo build --release --locked --features snapshots
target/release/vesper-gpui --scroll-bench 200
target/release/vesper-gpui --scroll-bench 1000
VESPER_GPUI_PAGE=prs target/release/vesper-gpui --scroll-bench 1000
for page in home mission library; do
    VESPER_GPUI_PAGE="$page" target/release/vesper-gpui --scroll-bench 200
done
```

The Chat fixture alternates user messages and Markdown replies with lists and code.
The PR fixture repeats a five-line hunk for each entry.
The other fixtures use synthetic queue entries and Library tiles without live
image downloads.
It drives pixel scroll events in both directions and measures 120 successive
window frame callback intervals after warmup. A separate 24-step measurement
times event dispatch and drawing without presentation. Compare against the
display interval (8.33 ms on a 120 Hz display). Callback timing alone cannot
confirm the number of frames the display physically presented.

## Compare the Mac conversation layout

For both Swift reference scripts, set `SWIFT_REFERENCE_ROOT` to the absolute
path of a clean, detached checkout of `697795fb`. The old Mac UI and its
fixture tests live in that revision.

Run `./scripts/compare-macos.sh` from this directory on the Mac host. It
builds the Swift test fixture in a temporary store and launches the signed
GPUI capture build. The six pairs in `target/comparison` cover compact and
standard tab widths at 1280, 860 and 760 points. They use the conversation
from `ChatComposerLayoutTests.wholeWindow`, including the long title. The
Swift side captures AppKit chrome. The GPUI scene omits system traffic
lights. Both fixtures include the pull request, canvas count, suggested
prompts and model controls. The second tab is a scratch note in GPUI.

Run `./scripts/knowledge-reference.sh` for a SwiftUI test window with the same
sample Markdown used by `demo.py --knowledge`. It copies a test fixture into
the Mac test target only for the run and cleans it up on exit. Compare
`target/comparison/knowledge-compact-1280.png` with `target/kn-page.png` and
`target/kn-preview.png` from the wide check.

The Chats sidebar filters loaded titles and groups saved chats above local
calendar days. Use the bookmark in the header to pin a chat. Command-K combines
server results, loaded pages and commands. Filter by source or type `>` for
commands. Use the arrow keys to preview a result, Return to open it and Escape
to return focus to the previous editor. Offline search covers loaded pages and
commands. Command-T opens
a new tab, Command-Shift-T duplicates the current page, Command-W closes a
tab and Command-Option-T reopens it. Tabs have independent history. Two tabs
on the same page share a draft and scroll position.
