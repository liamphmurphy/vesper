# Wisps · Product review

Open the [interactive mockups](mockups.html) offline. Each scene uses independent sample data. Nothing runs or changes on your account.

[Phase 1](https://github.com/liamphmurphy/vesper/pull/1047) connected write events. [Phase 2](https://github.com/liamphmurphy/vesper/pull/1050) added PR polling, standing goals, queued wakes, verifier outcomes, budgets and Persona tools. Neither phase supplied a master switch.

## Phase 3 · Opt in, draft and release

**20 December 2026.** The desktop implementation covers opt-in, standalone drafting, custom character previews and contract review in Chat. One-shots and automatic release with Undo remain planned. The mockups illustrate the intended end state.

### Draft from Settings

Open **Settings → Personal → Wisps**, turn Wisps on and choose **New Wisp**. Pick the Persona and describe the errand. For example, “Watch my pull requests and tell me when a build fails twice. Give it a tiny purple owl.”

Drafting costs one model call. The server queues a tool-free turn with a 30-second deadline. It checks permission before creating a hidden chat, before dispatch and again before saving the result. A successful draft opens the existing contract card in that chat. No check runs until release. A failed request keeps the description in the open sheet. Retrying an uncertain delivery uses the same request key.

Choose **Edit Wisp → Describe character** to redraw only the artwork or **Use default flame** to reset it. Redrawing uses another model call. The choice stays in the editor until release. The Settings list shows the saved companion with a written status.

[New Wisp](wisp-composer.png) · [Review with an owl](wisp-owl.png) · Linux GPUI captures with sample data

### Review an errand in Chat

With Wisps enabled, ask a Persona to watch for a recurring event. The Persona stages a contract through `propose_goal`. Review the wake rules, assumptions, setup, notification policy and proposed external actions. Choose **Edit Wisp** to adjust the instructions, title, notification rule, budget, worker speed or verifier. Ask for a new draft to change the wake sources.

Choose **Review contract** and then **Release Wisp**. Confirming starts the first check immediately. The accepted proposal keeps its original review notes. External changes require their own approval. Turning Wisps off retires pending Wisp proposals, so ask for a fresh draft after enabling again.

[Previous goal card](wisp-before.png) · [Wisp contract review](wisp-after.png) · Linux GPUI captures with sample data

### Character design

People can describe a companion when asking for an errand. A sleepy fox can watch builds and a tiny robot can check the calendar. Keep the flame as the default and the shared toolbar symbol. A Persona determines who does the work. The contract determines what it can do. Changing the artwork changes neither.

Preview the artwork alongside the contract. Let the person regenerate it or restore the default without losing edits. Reuse the existing animated SVG support and show the same six activity states across characters. Keep status legible in text and use a still pose with reduced motion. Keep the existing harness characters and tool activity scenes. A Wisp has no care requirements or rewards for checking in.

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

## Phase 4 · Interface previews

**GPUI handoff · 20 December 2026.** Use the connected 52 pt toolbar’s Needs you button next to usage and global search. Keep the ordinary inbox glyph when Off. When enabled, use one aggregate Wisp with the unresolved decision count. Keep Needs you and Updates, add Wisps between them, and retain non-Wisp requests. Fit the fly-out to the viewport. Leave the Chat inspector and the five global destinations intact.

Open the full feed under Mission Control. Keep a Chats filter for hidden Wisp threads. Use the selected row’s inspector for the contract, budget and recent checks. Reuse the anchored composer and scoped approval controls. Menu bar, shortcut, iPhone and Watch share the same contracts and decision IDs. Preserve explicit persona and model selection, activity scenes, keyboard focus and drafts.

References include the [toolbar](../../../rust/vesper-gpui/src/shell/toolbar.rs), [Mission Control tray](../../../rust/vesper-gpui/src/shell/hub/mission/tray.rs), [Settings navigation](../../../rust/vesper-gpui/src/shell/hub/tools/settings.rs) and [desktop standard](../../../rust/vesper-gpui/DESIGN.md). Phase 5 covers remaining integration gaps.
