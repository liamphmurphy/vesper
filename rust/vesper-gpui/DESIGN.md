# Vesper desktop design standard

Open **Help → Human Interface Guidelines** or search for “Human Interface Guidelines” in the command palette. The [interactive guide](../../docs/design-system/hig.html) opens locally in your browser. You can also open that file directly from a checkout. It needs no server or account. Its example permissions, chart and review checklist are local to the page. Links to the Knowledge references and source chat require the originating workspace.

The approved Home and Chat pair in **Vesper Human Interface Guidelines** sets the direction for desktop. Search Knowledge for **Designs/Vesper Human Interface Guidelines** and **Roadmap/Vesper v1.0 GPUI design language and release tracker**. A confirmed departure from the guidelines blocks release. Apply this to every view and state. Use [the route inventory](PARITY.md) to catch lost information or interaction.

## Building a surface

- Start with the shared shell and compact chrome. Keep global search global. Keep split, keyboard, page search, inspector and back navigation available. Keep destinations reachable when labels collapse. Preserve each tab's draft and scroll position.
- Keep Home, Chats, Spaces, Knowledge and Library in one horizontal icon row at every window height. Give each icon a tooltip, an accessible name and a clear selection state. Reserve the rest of the sidebar for the current view. Keep Appearance in Settings and leave the logo free of actions.
- Use the device clock for the Home greeting, date and landscape. Send the system time zone and current offset with the Home request so the agenda follows the same local day, including daylight saving changes. Mark reporting periods that use UTC explicitly.
- Resolve roles through `src/shell/palette.rs` and use the controls in `style.rs` and `hub.rs`. Dusk is the reference. Respect light mode, high contrast, text scale, reduced motion and saved choices. Keep artwork colors, user documents and palette samples literal. Repaint cached illustrations on palette changes.
- At default scale, use 12–13 pt metadata, 14–15 pt reading copy and 16 pt section headings. Use the larger Home greeting once. Separate sections with space and quiet rules. Give attention and selection a text or shape cue. Keep focus visible.
- Lead Home with the composer. Place decisions and the agenda next to sourced trends and recent work when space permits. Stack them at narrow widths. Expressive artwork belongs on Home or in persona activity. Keep reading and work areas quiet.
- In Chat, keep the answer readable above the anchored composer. Review cards identify who, action, target and scope. Distinguish one-time and lasting grants. Never use the display state to authorize an action.
- Use the native result renderers in `src/shell/rich`. Charts show the domain, units and missing values. Keep data accessible and distinguish copying a plot from copying the data. A Knowledge preview must never silently edit a source or run arbitrary HTML.
- Deliver interactive HTML inside Chat. A trip to Library to read HTML is a release blocker. On macOS, render a self-contained assistant app fence or the literal `chat_block` returned by `save_file` for a generated HTML file up to 1 MiB. Validate its provenance before loading. Keep the isolated frame offline. Keep source, retry and enlargement available. Ordinary HTML snippets and user uploads stay inert. Linux uses an experimental offscreen Qt WebEngine helper in a private network namespace. Keep Linux release acceptance open until a native session proves offline execution, focus, interaction and relaunch.

## Maintaining the guide

The guide ships as one offline document. Each Dusk entry pairs the source hex value with the final painted value. Run `cargo test --locked desktop_guidelines_match_dusk` in this crate after palette edits. The test prints the replacement JSON if the guide drifts. Review it before updating the `dusk` data block. Keep inherited series identified and label proposed guidance separately.

Run `node docs/design-system/test-hig.cjs` from the repository root with Playwright and Chromium available for interaction checks. Set `CHROMIUM` to use a local browser executable.

## Evidence for a change

Run these from `rust/vesper-gpui` in a graphical development session.

```sh
cargo fmt --check
cargo test --locked --features snapshots
cargo clippy --locked --all-targets --features snapshots -- -D warnings
scripts/capture-design.sh
```

The script prints the new capture directory. Check `study-home` and `study-chat` at 1280 × 825 against the approved pair. Inspect 760 pt light windows, populated routes, empty Home, split panes, pickers, approval and work states, diagrams and Settings. The route check verifies inventory only. Inspect clipping, focus order, hit areas, long names, error recovery, keyboard operation, zoom and reduced motion separately.

Use the [disposable server](README.md) for connected scenarios. Run `python3 demo.py --linked-data` to exercise authenticated Sheet and Base previews. On macOS also run `python3 demo.py --saved-preview` and `target/debug/vesper-gpui --web-check`. The former saves through MCP, renders the returned reference, relaunches and verifies script execution again. The latter exercises the WebKit isolation boundary, scroll, focus and tab changes.

Record the platform, build, route, state, expected result, observed result and evidence in Knowledge. Keep missing or failed checks open. Automated checks alone do not establish design approval.
