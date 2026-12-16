# Desktop Settings audit

The reference is `macos/Sources/Vesper/Settings` at `37186075`, immediately before the GPUI cutover. The 26 sidebar entries already existed. Several displayed only a list or a description. The table identifies where to change the controls in the packaged Mac app.

GPUI owns Settings navigation, search, the active pane and local preference controls. `src/shell/hub/tools/settings.rs` routes to the GPUI sections. The Mac app starts its sibling VesperHost process once. That process owns the settings file and native side effects. Changes use the existing private pipe. Preferences arrive separately from the authenticated connection, so a preference change does not reconnect the workspace. New windows receive the latest state.

The Mac editor column identifies functionality that opens in an additional window. These editors use the original views adapted to the current VesperHost services and authenticated connection. See `macos/Sources/VesperHost/Settings/Editor.swift`. Closing the window releases its forms and refreshes open Settings views. Standalone GPUI and Linux builds lack the Mac host.

| Pane | GPUI | Mac editor or system action |
|---|---|---|
| You | Name, role, photo preview, upload and removal, email addresses, primary address, Memory link | File picker |
| Appearance | System, light and dark modes, presets, interface and reading scales, avatar size, secondary tools and pins | Custom colors, variants, preview, contrast, import, export and reset |
| Memory | Recall sources, local-only access, folder and mailbox exclusions, browse, filter and edit memories | Bulk operations, import and export |
| Prompt Templates | Filter and edit templates | Variables, scope, slash commands and preview |
| Personas | Model and effort defaults, chat and mention visibility, follow-ups, Code Mode, image engine, SVG and proposal permissions | Avatar, approval rules, PR gates and memory |
| Credentials & API Secrets | Credential and API secret lists | Provider authorization, secret details and host restrictions |
| Connectors & Plugins | Connection tests, persona access and per-tool Ask, Allow and Off policies | Integrations, local plugin installation, space bindings and diagnostics |
| Mail Butler | Account and rule controls | Mailbox, server, triage and delivery configuration |
| Calendar & Reminders | Source list and sync | Apple Calendar, Reminders, CalDAV and permissions |
| Messaging Bridge | Bridge status and controls | Transport, allowlist, triage and quiet hours |
| Repositories | Sources, repository list and policies | Discovery, presets, automatic pushes and gate rules |
| Workspace | Setup checklist, concurrency, compaction presets and custom thresholds, image engine and media defaults | Provider credentials and advanced settings |
| Local & Offline Models | Provider discovery, Deep, Default and Fast model pickers, fallback, local background tasks and privacy locks by space and persona | Apple Intelligence setup and advanced provider details |
| Runners | Automatic subagent tiers, per-harness overrides and resets, host-folder workspaces, capacity and live runner details | Provisioning, nodes, runtime, environment and cache |
| Spaces | Create and open Spaces | Instructions and memory isolation |
| Sign-in | Owner status, username, password setup, password change and confirmation | |
| General | Menu bar, attention indicator, tabs, last window, Dock, login and follow-up prompts | Server profiles, pairing and runner contribution |
| Notifications | Alerts, action buttons, grouping, completed runs, sounds, categories and quiet hours | Test alert |
| Shortcuts | Record and enable Capture, Screenshot and Show/Hide shortcuts | Registration and conflict reporting |
| Files & Links | Dock drops, deep links and PR Workbench link handling | Finder Quick Actions |
| Terminal & Editor | Terminal app, editor app or validated terminal command | |
| Power & Stack | Sleep, battery, thermal limits, quit confirmation, restart, disk, slots and VM memory | Certificate selection, validation, logs and stack restart |
| Backups | Time Machine, schedule, destination, retention, status, encryption and passwords | Manual export, restore, folder selection and instance migration |
| Security | Approval authentication and individual scopes | System authentication and test prompt |
| iPhone Companion | Status and device revocation | TLS listener, endpoints, pairing QR, URI, devices and restart |
| Updates | Automatic checks, current version and last check | Check, release page, signed installation and restart |

## Routing and privacy checks

- In Runners, select Deep, Standard and Fast models independently for Claude Code, Codex and Antigravity. Parent model uses effort scaling. Turning routing off keeps the saved choices. Reset clears only the selected harness. Chat Auto remains independent.
- In Workspace, switch from a custom threshold to Off, then Server default. The API distinguishes zero, explicit null and an omitted field. Changing concurrency alone must preserve the threshold.
- In Memory, change source access and check that excluded folders or mailboxes survive. Local & Offline Models manages separate model restrictions on spaces and personas.
- In Personas, change the model and check the available effort choices. A hidden persona stays available to an existing conversation. In Connectors, expand Tool policies and confirm a change to one tool.
- The GPUI test for routing uses a simulated server. The Settings inventory checks pane names and order. Live provider catalogs, connected writes and Mac editor workflows require separate verification.

## Interaction differences and verification

- Changing the active server prompts for a restart to keep existing tabs, drafts and approvals tied to their original connection.
- Finder files are staged in unsent chat drafts. The Swift file picker offered a choice of existing chat or new chat before sending.
- GPUI keeps ⌘0 for Mission Control. Use ⌥⌘0 to reset interface text size. Text sizes and palette roles apply to the GPUI components that consume them. Native sheets follow macOS.
- GPUI keeps mandatory device authentication for sensitive desktop and VM permissions independently of the optional approval scopes.
- Run `python3 scripts/check-parity.py` for labels and order. Run `cargo test --locked --features snapshots` for pane navigation, preference updates, mouse history and validation. Run `scripts/check-settings-host.sh` on macOS after staging the Mac FFI to exercise the private pipe and relaunch in a disposable directory. The host tests cover saved configuration and editor routing.
- Verify physical mouse input, login registration, global shortcuts, system permissions, OAuth, Keychain, pairing, restores and signed updates on a suitable device before relying on them. The disposable helper test leaves system integrations off.
