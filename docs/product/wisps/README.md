# Wisps · Product review

Open the [interactive mockups](mockups.html) offline. Each scene uses independent sample data. Nothing runs or changes on your account.

[Phase 1](https://github.com/liamphmurphy/vesper/pull/1047) connected write events. [Phase 2](https://github.com/liamphmurphy/vesper/pull/1050) added PR polling, standing goals, queued wakes, verifier outcomes, budgets and Persona tools. Neither phase supplied a master switch.

## Phase 3 · Opt in, draft and release

**20 December 2026.** Wisps and automatic release each start off. A one-shot has a $1 total default. A standing errand defaults to $2 per week. You can create, review and steer errands from the desktop and review them on paired devices.

### Draft from Settings

Open **Settings → Personal → Wisps**, turn Wisps on and choose **New Wisp**. Pick the Persona and duration, then describe the errand. For example, “Watch my pull requests and tell me when a build fails twice. Give it a tiny purple owl.”

Drafting costs one model call. The server queues a tool-free turn with a 30-second deadline. It checks permission before creating a hidden chat, before dispatch and again before saving the result. A successful draft opens the existing contract card in that chat. No check runs until release. A failed request keeps the description in the open sheet. Retrying an uncertain delivery uses the same request key. **Edit by hand** skips generation.

With automatic release enabled, an eligible desktop draft shows **Undo** for ten seconds. Undo or switching away keeps it for manual review. Closing the app leaves no server timer to start a check. Only a read-only draft in a dedicated microVM session with explicit empty action, setup and ambiguity lists qualifies. A standing draft needs a single daily, weekly, monthly or hourly-or-slower interval source. Event filters, cron, combined schedules and higher budgets go to review. One-shots must have no wake sources. The server rechecks the grant, proposal and runner before release.

Choose **Edit → Describe character** to redraw only the artwork or **Use default flame** to reset it. Redrawing uses another model call. The choice stays in the editor until release. The Settings list shows the saved companion with a written status.

[Previous composer](wisp-composer.png) · [New Wisp](wisp-duration.png) · [Review with an owl](wisp-owl.png) · Linux GPUI captures with sample data

### Review an errand in Chat

With Wisps enabled, ask a Persona to watch for a recurring event. The Persona stages a contract through `propose_goal`. Review the wake rules, assumptions, setup, notification policy and proposed external actions. Choose **Edit** to adjust the instructions, title, notification rule, budget, worker speed or verifier. To revise a released standing errand, ask the Persona to change its instructions, notification rule or wake sources. The `update_wisp_contract` tool stages a replacement. The current rules stay in effect until the owner accepts.

Choose **Review Wisp** and then **Release Wisp**. Confirming starts the first check immediately. The accepted proposal keeps its original review notes. External changes require their own approval. Turning Wisps off retires pending Wisp proposals, so ask for a fresh draft after enabling again.

[Previous goal card](wisp-before.png) · [Wisp contract review](wisp-after.png) · Linux GPUI captures with sample data

### Adjust an existing Wisp

In **Settings → Personal → Wisps**, choose **Edit** between checks. Change the name, instructions, notification rule, persona, worker model, effort, budget, placement or access. Open **Advanced settings** to adjust verification and ordered runner targets. A single interval can be edited in hours, minutes or seconds. Ask in the original chat to change calendar schedules, event filters or a combination of wake rules.

Save applies your choices at the next check. A failed save keeps your edits. If a check or another window changed the Wisp, reopen the latest version before saving. The original chat retains its own model and effort.

**Unlimited** removes the Wisp spending cap while both worker and verifier use supported plan sign-ins. Plan limits still apply. A missing sign-in, an API key or a Local model requires a positive spending limit. If either plan sign-in changes, checks pause until you reconnect and resume or save a limit. Automatic releases always start with a limit.

The [desktop review](desktop-review.md) shows the Wisp editor, chat cards and confirmation layout with sample data.

### Keep a Wisp running while your laptop sleeps

1. Open **Settings → Runners → Placement**. Give the cloud runner the label `always-on`. A recent heartbeat only tells you that a runner is online right now.
2. Edit **Wisps** and choose **Require** with `label:always-on`. **Automatic** uses the workspace default. **Prefer** tries the listed targets first and then allows another eligible runner. **Require** waits for one of the listed targets. Separate alternatives with commas, in preference order. Use `node:gke-0` to target one machine.
3. Check **Execution** before release. Wisps start in a microVM. For a host-only GKE runner choose **Edit → Require**, enter the target, and explicitly select **Direct host access**. This permits access to files and tools outside the sandbox on every check. Host approval prompts, Space locks and machine pins still apply. Automatic release never grants host access.
4. Check Wisp details for the last worker, next check and pending work. When no eligible match has capacity, the turn stays pending and retries automatically. Edit placement between checks. A reviewed Persona change to placement uses microVM execution unless you separately grant host access from Wisp details.

Personas can call `list_runners` to inspect runner IDs, OS, architecture, isolation and labels. For example, ask for a contract requiring `label:always-on`. Discovered labels such as `os=linux`, `arch=aarch64` and `sandbox=vm` describe runner reports. They never grant capabilities. Keep the control plane online and check whether an integration still depends on a particular device.

[Before](placement-before-study.png) · [Runner review](placement-final-study.png) · [Compact review](placement-final-760.png) · Native GPUI captures with sample data

### Character design

People can describe a companion when asking for an errand. A sleepy fox can watch builds and a tiny robot can check the calendar. Keep the flame as the default and the shared toolbar symbol. A Persona determines who does the work. The contract determines what it can do. Changing the artwork changes neither.

Preview the artwork alongside the contract. Let the person regenerate it or restore the default without losing edits. Reuse the existing animated SVG support and show the same six activity states across characters. Keep status legible in text and use a still pose with reduced motion. Keep the existing harness characters and tool activity scenes. A Wisp has no care requirements or rewards for checking in.

## Phase 3 design and acceptance targets

The following sections preserve the design targets for regression review. The walkthrough above describes the implemented flow.

### 1. Enforce Off on the server

- Store two independent flags for the person in this workspace. Wisps and automatic release both default to **Off**, including upgrades and imports. Expose versioned, authenticated `GET /api/v1/wisps/settings` and conditional `PUT`. Only the person can change the flags. Publish changes to all clients. Missing or unreadable permission fails closed. Reject stale writes and show Retry on a failed read or save.
- Cover every standing goal, even inside Chat, and every Wisp including a one-shot. Keep ordinary bounded Chat goals, Inbox, workflows, scheduled tasks and PR polling working. While Off allow list, inspect, dismiss, sleep and stop. Return `wisps_disabled` with a Settings link for attempts to start work. Suppress offers in shared Persona guidance. Enforce the policy in MCP and HTTP.
- Check the stored owner before creating a hidden session, drafting, proposing or releasing through either `POST /wisps` or `POST /chats/{id}/goals`. Serialize permission changes with admission. Carry the permission revision to the final Node Link assignment. Cover release, manual, interval, scheduled, trigger and catch-up wakes, queued drain, resume, countdown, steering, approval resolution and verifier retries. A manual wake may override a budget hold, never Off.
- **Turning off** clears automatic release, parks existing errands, invalidates queued work and pending releases, and requests cancellation of assigned turns. Show Stopping until acknowledged. Account for work already done, which can still cost money. No follow-on verifier, action, notification or retry. Keep history, drafts and unresolved decisions. Fence late events and stale clients by revision and event time.
- **Turning back on** allows new drafts. Existing errands stay asleep until resumed individually. Advance schedules from now, drop events from the disabled interval and require fresh review of pending grants. Never replay the backlog, even after restart.

### 2. Give the person control

Add **Settings → Personal → Wisps** with a visible Off state, scope, defaults and a list for inspecting, resuming or stopping existing errands. Confirm disable with affected count, cancellation limits and what stays saved. Show the ordinary Needs you tray when Off. No provider connection, goal approval or persona can flip this switch.

Show the persona's model, Fast worker, High verifier, $2 per standing week or $1 total for a one-shot and inherited quiet hours. Label the UTC reset and potential final-wake overrun. Explain a manual budget override before spending. Automatic release stays separately opt-in.

### 3. Draft one reviewable contract

1. Authenticate and check permission before `POST /api/v1/wisps/draft`. Bind owner, workspace, trusted origin, request key and version server-side. Preserve prompt, owner choice, lifetime and model. Reuse Chat context or create a hidden standalone draft session. Return the draft ID and editable placeholder immediately. Retrying the same request returns the same draft.
2. Run one Fast `wisp_draft` turn on the chosen harness. Include local time and zone, permitted integrations, functioning wake sources and defaults. Treat external text as untrusted. Allow only the proposal tool. Validate exactly one `propose_goal` contract using the Phase 2 schema. No background registration or external action during drafting.
3. Update the card in place. Show title, owner, criteria or notify policy, duration, schedule and zone or event filter, model, speed, verifier, estimate, budget period, proposed actions, missing setup and uncertainties. Ask one inline question at a time. Aim for p50 under 6 seconds. On timeout at 30 seconds, malformed output or missing capability, preserve edits and offer Retry or Edit by hand. Late responses cannot overwrite edits.
4. Default to preview. Edit, cancel or explicitly Release the reviewed version. Revalidate scope and permission, reject stale submissions and atomically bind one goal and its sources. Duplicate release returns the same result. One silent standing baseline establishes the comparison point without notifying or acting. One-shots retain bounded completion.
5. `update_wisp_contract` stages an owner-reviewed edit. Keep the existing contract until accepted. Widening scope requires new consent. External writes always require a separate approval naming the precise action and target. Store verifier outcomes once per wake. Suppress quiet checks and baseline pushes. Respect notification preferences and quiet hours.

### 4. Evaluate automatic release conservatively

Apply the six rules below at draft completion and again at dispatch. Derive origin and runner independently of model output. Reject incomparable budgets, unknowns and combinations of sources that could exceed one wake per hour. An event without an enforced rate limit goes to preview. Record an Updates entry and offer Undo for 10 seconds. Defer dispatch during that window. Undo, a changed version or disabling must cancel it without a paid baseline. Keep this option unavailable on clients that cannot show Undo.

Require both opt-ins plus all six checks.

1. Read and notify only, with no side effects.
2. At most the configured default and $2 per standing week or $1 total for a one-shot.
3. At most one wake per hour across all sources.
4. No ambiguities or setup gaps.
5. Trusted fly-out, hotkey, iOS, Watch or Chat source. Exclude mail, iMessage and external content.
6. A resolved non-host runner.

### 5. Release criteria

- Start with failing disabled-create and disabled-wake tests. Cover fresh install, upgrades, two users and workspaces, both creation routes, direct MCP and HTTP, manual override, all wake paths, late delivery, approval, cancellation and re-enable. Prove zero new assignments while Off and unchanged ordinary goals and automations.
- Test draft errors, edited placeholders, stale approvals, duplicate release, every automatic-release disqualifier in isolation, acceptance and Undo. Exercise silent baseline, queued events, budget reset, notification deduplication and disable during worker or verifier in Golden Spine with Postgres.
- Exercise Claude Code, Codex, Antigravity and Local via registry fixtures. Report live and simulated results separately. Run targeted GPUI interaction tests, vendor and GPUI lints and PR gates. Verify keyboard, focus return, draft recovery, 760 and 1280 pt, both appearances, 175% text, high contrast and reduced motion. Capture before and after.

## Phase 4 · Desktop and companion walkthrough

Use **Needs you** next to usage and global search. When enabled, the shared flame opens a fly-out with **Needs you**, **Wisps** and **Updates**. The ordinary inbox stays available with Wisps off. On Mac, use the menu bar or ⌥⇧⌘W to draft. Adding Option preserves the existing Close Window shortcut.

Open **Mission Control → Wisps**, select an errand and inspect the contract, budget and checks. Use the editor to send instructions. Switch the Chats filter to Wisps to find its thread.

[Desktop feed](wisp-feed.png) · [Compact feed](wisp-compact.png) · Linux GPUI captures with sample data

On iPhone open Wisps from Activity or More, or use the shortcut to draft. Review and release explicitly. The [paired Watch and Lock Screen](../../../ios/README.md#wisps-on-apple-watch-and-the-lock-screen) show status. Use **New Wisp** on Watch to dictate an errand and finish it in the iPhone composer. The Watch can answer specific run approvals through the phone. Other requests open on the phone.

References include the [toolbar](../../../rust/vesper-gpui/src/shell/toolbar.rs), [Mission Control tray](../../../rust/vesper-gpui/src/shell/hub/mission/tray.rs), [Settings navigation](../../../rust/vesper-gpui/src/shell/hub/tools/settings.rs) and [desktop standard](../../../rust/vesper-gpui/DESIGN.md).

## Phase 5 · Integration boundaries

Standing baselines stay silent. After baseline, a current grant and a verifier decision of `needs_you` or `blocked` can produce an informational APNs alert that opens the chat. `notify` stays in the feed. External approvals keep their own decision IDs. The Wisp Live Activity refreshes through the active iPhone app.

The draft uses the available integrations. GitHub changes arrive through polling. Calendar writes require EventKit on the Mac, public web checks use `fetch_url`, and Co-Pilot requires a shared tab. Outbound messaging depends on the connected Mac’s iMessage capability. Requests outside these capabilities need setup or manual review. There is no standalone browser, webhook receiver or new messaging provider in this release.
