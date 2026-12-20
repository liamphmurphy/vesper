# Vesper desktop design standard

The [offline Human Interface Guidelines](../../docs/design-system/hig.html) and this implementation standard govern every desktop view, state and overlay. Open the HTML file from a checkout, **Help → Human Interface Guidelines**, or the command palette. The guide includes working examples, a review checklist and release criteria. No account or workspace is required.

Start with sections 13 and 14 for the Home and Chat layouts. Match the approved mockup for the specific change, including copy, action placement, keyboard behavior and recovery. Describe any necessary adaptation at narrow widths. Check the [route inventory](PARITY.md) for lost information or interactions. A confirmed violation blocks release even on a low-priority surface. Items marked proposed remain optional.

## Building a surface

- Start with the shared shell and compact chrome. Keep global search global. Keep split, keyboard, page search, inspector and back navigation available. Keep destinations reachable when labels collapse. Preserve each tab's draft and scroll position.
- Keep Home, Chats, Spaces, Knowledge and Library in one horizontal icon row at every window height. Give each icon a tooltip, an accessible name and a clear selection state. Reserve the rest of the sidebar for the current view. Keep Appearance in Settings and leave the logo free of actions.
- Use the device clock for the Home greeting, date and landscape. Send the system time zone and current offset with the Home request so the agenda follows the same local day, including daylight saving changes. Mark reporting periods that use UTC explicitly.
- Resolve roles through `src/shell/palette.rs` and use the controls in `style.rs` and `hub.rs`. Dusk is the reference. Respect light mode, high contrast, text scale, reduced motion and saved choices. Keep artwork colors, user documents and palette samples literal. Repaint cached illustrations on palette changes.
- At default scale, use 12–13 pt metadata, 14–15 pt reading copy and 16 pt section headings. Use the larger Home greeting once. Separate sections with space and quiet rules. Give attention and selection a text or shape cue. Keep focus visible.
- Lead Home with the composer. Place decisions and the agenda next to sourced trends and recent work when space permits. Stack them at narrow widths. Expressive artwork belongs on Home or in persona activity. Keep reading and work areas quiet.
- Use the shared composer modes in active chats and docks. Keep persona, model and effort visible together. Queue is the default. Only an explicit Send submits the selected mode. Keep Stop available separately and show queued text above the draft.
- Use the shared viewer for fullscreen results and attachment previews. Fit original artwork in both dimensions, keep controls clear of the native window buttons and reserve the inline space. Restore focus and scroll on exit.
- In personal Chat, use one reading column. Keep runtime details on demand and limit the rail to Outline and Threads. Spaces retain their execution controls. Preserve active work, approvals, warnings and recovery in both.
- Choose integrated, lightweight or contained presentation in `src/shell/rich/frame.rs` for each new block. Use the canonical kind for aliases. Follow §11 of the HIG for titles, interaction boundaries and contextual controls. Exercise hover, keyboard focus, source round trips and the related fullscreen view.
- In Chat, keep the answer readable above the anchored composer. Review cards identify who, action, target and scope. Distinguish one-time and lasting grants. Never use the display state to authorize an action.
- Use the native result renderers in `src/shell/rich`. Charts show the domain, units and missing values. Keep data accessible and distinguish copying a plot from copying the data. A Knowledge preview must never silently edit a source or run arbitrary HTML.
- Deliver interactive HTML inside Chat. A trip to Library to read HTML is a release blocker. On macOS, render a self-contained assistant app fence or the literal `chat_block` returned by `save_file` for a generated HTML file up to 1 MiB. Validate its provenance before loading. Keep the isolated frame offline. Keep source, retry and enlargement available. Ordinary HTML snippets and user uploads stay inert. Linux uses an experimental offscreen Qt WebEngine helper in a private network namespace. Keep Linux release acceptance open until a native session proves offline execution, focus, interaction and relaunch.

## What CI checks

Run `make lint-gpui lint-vendor-agnostic` from the repository root. The [harness standard](../../docs/dev/harness-compatibility.md) also applies to interface changes. The desktop lint checks additions in `rust/vesper-gpui/src` against the base revision. It parses Rust expressions across lines.

- Use semantic roles such as `rgb(TEXT)` and `rgb(BORDER)`. Define roles in [style.rs](src/shell/style.rs) and map them in [palette.rs](src/shell/palette.rs). Direct integer colors in `rgb` or `rgba` outside those files fail the check.
- Use at least 12 pt for interface text at default scale. The check covers literal values in `.text_size(px(…))`. Verify computed sizes and zoom in a running view.
- Use the shared `Button` control. Give an icon button a visible `.label(…)` or an explicit `.accessibility_label(…)` and add a tooltip. The check covers direct `Button::new(…).icon(…)` chains. Review names on custom controls and helpers, tab order and focus manually.

For literal colors or sizes that belong to rendered content, such as a slide or a palette sample, put `// hig-content: slide fill` on the literal's line and replace the example reason with the actual one. Keep this exception out of interface chrome. The lint cannot evaluate macro expansions, inferred roles or visual hierarchy.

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

The script prints the new capture directory. Compare `study-home` and `study-chat` at 1280 × 825 with the guide and any approved mockup for the change. Inspect 760 pt light windows, populated routes, empty Home, split panes, pickers, approval and work states, diagrams and Settings. The route check verifies inventory only. Inspect clipping, focus order, hit areas, long names, error recovery, keyboard operation, 175% interface text, high contrast and reduced motion separately.

Use the [disposable server](README.md) for connected scenarios. Run `python3 demo.py --linked-data` to exercise authenticated Sheet and Base previews. On macOS also run `python3 demo.py --saved-preview` and `target/debug/vesper-gpui --web-check`. The former saves through MCP, renders the returned reference, relaunches and verifies script execution again. The latter exercises the WebKit isolation boundary, scroll, focus and tab changes.

In the pull request, record the build, platform, route, state, expected result and observed behavior. Attach before and after captures with disposable sample data for meaningful visual changes. Identify unverified platforms and failed checks. Review the actual workflow before granting design approval.
