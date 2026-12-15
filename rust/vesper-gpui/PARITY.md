# GPUI desktop comparison with SwiftUI

The SwiftUI app remains the reference and owns the local server. GPUI is a separate development build for testing against an existing server. These rows describe the journeys available to try and the exceptions found during review. No row implies final user acceptance.

## Scope check

Run `python3 scripts/check-parity.py` in this directory after changes to Swift navigation. It compares the paths below with VesperCore’s NativeRoutes.swift and the Settings names and order with SettingsView.swift. It cannot verify a click, a layout, a server operation or a shortcut. For behavior, start with NativeScreenHost.swift and the screen it dispatches to. GPUI dispatch lives in src/shell/hub.rs and src/shell/hub/tools.rs.

| Swift paths | GPUI behavior to exercise | Differences and further checks |
| --- | --- | --- |
| `/` `/setup` `/home` `/apps` | Connect by device approval, restore the workspace or start a conversation from Home. Open the agenda, calendar and reminders. | Setup connects to an existing server. First-run stack provisioning and offline startup remain separate work. |
| `/inbox` `/mission` | Review approvals, mail and inbox entries. Filter and clear a queue. | Both use Mission Control. Check the full mail account and provider flows separately. |
| `/chat` `/chat/:id` | Stream, interrupt, review permissions, switch models, search and reopen, inspect activity, and review workflow input before starting it. | Test real voice, long conversations, live tool scenes, embedded media and every rich block with the same account. |
| `/spaces` `/spaces/new` `/spaces/:id` | Create and select spaces, edit context, draft separately and open related chats. | Check coordinator behavior with real multi-persona work. |
| `/library` `/pdf` | Upload, preview, rename, select, open PDFKit, highlight and save a copy. | Space documents are read-only. The Mac reader is a separate process. Test OS playback and print dialogs. |
| `/knowledge` `/knowledge/:id` `/knowledge/:id/*` `/wiki` `/wiki/*` | Explore and switch pages, edit Markdown, view images and page through PDFs inline, compare history and resolve a conflict. | Check long paths and anchors. Generic links resolve the first page ID. Test IME and selection with large real documents. |
| `/knowledge/graph` `/knowledge/connect` `/knowledge/bases` `/knowledge/bases/:id` `/knowledge/attachments/:id` | Explore connections, open a saved table and preview an attachment. | Test complex vault filters and attachment types. Connections use the Graph panel. |
| `/workflows` `/workflows/:id` `/workflows/runs/:id` | Edit and publish a graph, start a run and inspect execution. | Check drag interactions and provider-specific nodes. |
| `/prs` `/prs/:owner/:repo/:number` | Filter reviews, inspect changes and prepare replies. | The disposable server has no GitHub configuration. Check live review and merge flows separately. |
| `/war-room` `/war-room/:id` | Assemble a panel, review synthesis and record a decision. | Test real provider timing and recovery. |
| `/scheduled` `/reports` `/costs` | Edit schedules, inspect highlights and group daily spend by model or persona. | Verify time zones, large ledgers, drill-downs and charts on populated accounts. |
| `/learn` `/learn/:id` | Plan courses, study lessons, answer checks and grade retention cards. | Some edits use structured text. Test full generated courses. |
| `/recorder` | Record microphone audio, review before saving, inspect past recordings. | One-hour limit, macOS 26, installed speech model for transcription. No system audio or speaker separation. Synthetic audio exercised saving. |
| `/evals` | Configure suites, cases and candidates, inspect results. | JSON case editing. Check live scoring with credentials. |
| `/http` | Work with collections, requests, import, history and responses. | Some fields use JSON. No external request was sent for verification. |
| `/desktops` `/desktops/:id` | Manage server desktops, attach display or terminal, send keyboard and pointer input. | Local WebSocket tests only. Test real guests, key layouts, sound, clipboard and terminal fidelity. Local VM administration remains in SwiftUI. |
| `/artifacts/:id` `/artifacts/:id/review` | Read current content and versions and submit review. | Shared detail view. Check interactive mockups and spatial annotations. |
| `/apps/slides` `/apps/slides/:id` `/present/slides/:id` | Open decks, change slides or layers, save versions, present with arrows and export. | Check embedded assets, complex PowerPoint exports and direct manipulation. |
| `/apps/designs` `/apps/designs/:id` `/present/designs/:id` | Open artboards, edit layers, present and export SVG. Home also links to Canvases. | Forms handle geometry. Drag, resize, history and rendering fidelity need more work. |
| `/apps/:slug` | Explicitly open an isolated Mac WebKit view. Check focus, navigation and scoped requests. | Limited bridge. Desktop APIs, sockets, media and authoring need separate checks. |
| `/print/knowledge/:id` `/print/artifacts/:id` | Preview formatted text in the Mac reader. Printing requires another click. | Basic headings and inline Markdown. Complex attachments, pagination and printed output need comparison. |
| `/native-debug` `/native-debug/:id` `/native-debug/markdown` `/native-debug/scenes` `/native-debug/embeds` | Swift development fixtures only. | No equivalent debug routes in the GPUI app. Use the snapshots build for diagnostics. |

## Desktop design checks

Compare the native window with the approved Workbench, Palette, Model and
Branch references at 1440 × 900. Repeat at 760 × 720 to check the overlay,
scrolling, clipping and dismissal. The following capture uses a disposable
fixture, the normal GPUI views and the separate snapshot bundle.

```sh
cd rust/vesper-gpui
./scripts/build-macos.sh --features snapshots
for view in workbench palette model branch; do
  for width in 1440 760; do
    VESPER_GPUI_MOCK="$view" VESPER_GPUI_REFERENCE="$width" \
    VESPER_GPUI_SNAPSHOT="target/ui-$view-$width.png" \
    "target/snapshots/Vesper GPUI.app/Contents/MacOS/Vesper GPUI"
  done
done
```

- Check ⌘K from Knowledge, switch to ⇧⌘K, then use Escape to return to the draft.
  The authenticated Knowledge test looks for a server Space from Knowledge.
- Reverse the sidebar while it is moving. Repeat with Reduce Motion enabled.
  Verify both panels, the picker, the palette and tool details.
- In Live, check that parallel tool calls keep their own arguments, timing
  and outcomes. Trace retains the original events. Retry opens the existing
  last-turn confirmation. Branch opens the first file with colored changes.
- Captures exclude macOS window controls. The fixture uses the initial avatar
  fallback. Server data determines actual artwork, durations, model options
  and snippets. The palette dims its backdrop without the HTML blur.

## Outside the route registry

- Compare MainMenu.swift, ToolbarController.swift, TabStripView.swift and WindowRootController.swift. Try ⌘K, ⌘F, ⌘D, ⇧⌘D, swap and zoom, new windows and draft recovery. Find covers loaded messages and selected lists. Check tab transfer between windows, full command coverage and global shortcuts separately.
- Settings has all 26 sidebar entries. Compare individual controls, persistence and relaunch behavior. GPUI uses the dark palette. Desktop notifications, local server management, backups, security, companion pairing and updates still depend on SwiftUI or have informational sections.
- Test VoiceOver, keyboard-only navigation, accessibility announcements, actual input methods, display scaling, scrolling cadence, idle resource use, sleep and reconnect. Automated accessibility and marked-text checks cover a subset.
- Linux verification, packaging for distribution, data migration, rollback and the final change of app ownership remain open.

## Evidence for this pass

The README lists commands for both Rust configurations and ten disposable-server scenarios. The Mac comparison scripts capture 19 GPUI pages at 760, 860 and 1280 points in both toolbar modes, plus separate Chat captures. Swift fixtures cover a smaller set. Compare matched states before judging visual fidelity. Some Swift fixtures were signed out or still loading, so those pairs only establish layout. Keep generated screenshots and test profiles under target. Record personal trials and open issues in the GPUI Migration Knowledge inventory.
