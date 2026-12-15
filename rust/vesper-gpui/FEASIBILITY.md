# GPUI desktop feasibility, 15 December 2026

**Keep GPUI as a parallel client.** The macOS prototype can handle a real
Vesper chat and embed an interactive native WebKit view. The largest unresolved
cross-platform question is how to integrate a WebView under Wayland and X11.
Keep shipping the SwiftUI Mac app and iOS companion while investigating that
question. Windows is outside this evaluation.

## Mac evidence

The checks in [README.md](README.md) ran on Apple Silicon, macOS 27.2.1,
Rust 1.100.1, GPUI 0.3.0 and PostgreSQL 17.11. Both default and snapshot
builds launched. The snapshot suite passed six tests, including the three
default tests. The shared app core passed four and the TUI library passed
two. Formatting and Clippy passed for the prototype.

| Area | Observed | Remaining work |
| --- | --- | --- |
| Window | Inspected GPUI scenes at 1160 and 760 points wide. Compact arrows and flat tabs share a charcoal bar. The active tab uses a neutral fill. The sidebar, breadcrumb, blue action and darker transcript follow the current Mac palette. | The original reference image was unavailable in this workspace. The design check used the navigation changes in #1054 and the Rust palette. A matched SwiftUI screenshot comparison, traffic lights and system chrome still need visual review. |
| Session | The anonymous spaces request returned 401. A fresh one-time code yielded a session cookie. GPUI used the shared Rust transport, in-memory app runtime and typed API to open Desktop Lab, create a chat and send text. | Only the first tab is connected. A real profile picker, secure storage, multi-chat synchronization, older history and reconnect recovery need work. |
| Stream | A 1160-point run displayed eight distinct SSE text updates before the proposal settled and another three during the introduction. The server transcript replaced provisional Markdown. The count can vary with frame scheduling. | The test uses a paced fake harness. Measure real provider latency, interrupted turns, memory and frame time under sustained load. |
| Decision | The harness called Vesper's propose_persona tool. Approve created Atlas and the server stored the decision and introduction. A separate decline run stored the rejection and no Atlas message appeared. | The automated checks call the view's button handlers. Blocking shell permissions, repository pushes and their distinct review surfaces remain untested. |
| Rendering | Selectable Markdown, a JSON fence and an animated character rendered in the transcript. A pulsing add-persona badge appears for a pending proposal. The body and eyes use the shared character motion evaluator. | The sample draws one custom character and a proposal state. Port the full activity catalog, arbitrary sanitized character rigs and rich blocks. Profile long chats and virtualize offscreen messages. |
| Editing | GPUI tests covered tab focus, drafts, paste, undo, Japanese marked text, a simulated drop that inserts only a file name, and accessibility labels. Selected text in an older message stayed copyable through two updates. Scroll position stayed fixed away from the bottom and followed new paragraphs at the bottom. | Test a real input method, VoiceOver reading order, keyboard traversal, live announcements, Finder drags, selection inside a changing Markdown block and multi-message selection. Knowledge is a scratch editor. |
| Inline app | A bundled planner ran in WKWebView through GPUI NativeView. The test changed a slider and checked the calculation, temporary storage, absence of a message bridge and a blocked fetch. AppKit first responder moved into WebKit and back out. A 160-point transcript scroll reduced the visible 280-point view to 136 points. Switching tabs hid and restored it. | Only fixed trusted HTML is accepted. Before accepting authored content, enforce navigation and popup policy, compile resource filters, and test hostile content, nested scrolling, overlays, resizing and cleanup. Playgrounds also need separate origin and session handling. |

## What the prototype exposed

- The shared API sent the stored field `body_md` to an endpoint expecting
  `body`. The disposable server returned 422 for the former and 202 for the
  latter. The live and offline submission code now share the correct payload.
  Chat summaries also read nested space and persona fields and use
  `current_run_id` only while running.
- In this setup, the unmodified fake harness produced one visible text update
  per turn despite word-level harness events. The test adapter emits several
  completed assistant blocks and one complete final result. This exercises
  actual Node Link, SSE, the stream store and GPUI. Production token-level
  behavior needs its own check. The backend and shipping SwiftUI code are unchanged.
- GPUI 0.3.0 documents native view composition as macOS-only in
  `src/window/native_view.rs`. The demo keeps WebKit imports and dependencies
  behind the macOS target. Linux enables X11 and Wayland. No Linux build,
  screenshot, accessibility test or WebView integration was performed.

## Next decision and cost

Budget **6–12 additional agent hours and 1–2 hours of hands-on review**
for a Linux build and window, a WebKitGTK embedding experiment on both
display servers, matched captures, and a Mac input and accessibility pass.
If focus, clipping or isolation fails, price a platform-specific embedding
layer before committing to the migration. A browser launch alone cannot
satisfy inline Custom Apps, Playgrounds and interactive reply blocks.

For planning, allow **25–50 aggregate agent hours** for a usable two-platform
chat client and **110–220 hours** for desktop parity including chat. These
ranges overlap. They include time to validate the server contract across
features and build native adapters for credentials, notifications, shortcuts,
recording, file dialogs, packaging and updates. They assume the existing Mac
local backend, a remote server on Linux and an unchanged iPhone app. The
prototype measured no production-scale throughput. Re-estimate after Linux
embedding and native accessibility have evidence.
