# Chat card audit

Compared GPUI at `3ca36f8d` with the SwiftUI Chat directory at `9e309c1b` (the same Chat files as `697795fb`). The old source can be read with `git show 9e309c1b:macos/Sources/Vesper/Native/Chat/ChatProposalCardsView.swift`. The current HTTP handlers define the accepted requests.

## Why the skill could disappear

In Swift, `ChatTranscriptProposalsSlot` in `ChatTranscriptView.swift` mounted an always-present query owner. The actual cards appeared only once the queries answered. A persona could finish a turn without writing an assistant message and the pending request still had a place to appear.

GPUI fetched four permission lists and looked for the first persona proposal during transcript reconciliation. Neither path fetched skills. The skill service stores proposals independently of Markdown. Its list spans the workspace, and `skill_proposal.updated` can arrive after a turn settles. Waiting for another text delta or scanning a reply for a skill fence would miss this case.

In GPUI, `shell/proposals/contract.rs` now owns the source, filter and permitted decisions for each additional list. `shell/proposals.rs` owns the per-document state, request lifetime and placement. `shell/history.rs` includes standalone cards in the virtual list even when the chat has zero messages. The header's **Review** button scrolls to the first pending standalone request. Existing reply anchors and the new tail rows both participate in list measurement.

## Inventory and disposition

| Swift surface | GPUI before this pass | Rust behavior after the pass |
|---|---|---|
| Tool, connector-use and secret-use approvals, execution changes | Already in `shell/permissions` | Retain the existing scoped choices, host restrictions, device check and fresh-record comparison. Setup requests have separate routes. |
| Skill proposal and learning banner | No reads | Load pending workspace proposals. Include matching chat IDs and unassigned proposals, exactly as Swift did. Show active jobs for this chat. Show source, scope, replacement or removal, rationale, evidence, capacity, findings and literal SKILL.md. Approve or reject through the skill service. |
| VM dependencies and settled receipts | No chat request list | Show packages, removals, capability, boundary notes, scope choices and progress. Post approval and scope separately. Place receipts using the shared VM placement logic. Dismiss settled receipts locally, retaining the last 500 dismissals per account and window. |
| Connector setup and API secret setup | Only use-time permissions | Review target and configuration, require the bundle digest for packaged code, authenticate desktop stdio, handle token entry and OAuth, save a host-bound secret or decline. Input stays outside the chat draft. |
| Persona and character | One pending persona blocked the composer | Keep that first prompt, show additional proposals once, and preview character SVG through the existing character renderer. |
| PR gate settings and push requests | Push review in the inspector and inline summaries only for matched messages | Add gate-setting review and pending push cards even without a parent message. Reuse the inspector's head and gate checks. Keep completed push summaries with their messages. |
| Calendar changes | No chat review | Show the current session's proposed event payload, support individual and batch decisions, and reload after partial success. |
| Workflow and research | Start controls and research already present | Keep the launch review and research controls. Show workflow steps and waiting gates. Check required results and retry limits before enabling decisions. |
| Goals | Read-only inspector | Render proposed contracts, budget and criteria, edit criteria, prompt, verifier and limits, start, dismiss or suppress suggestions, show current progress, offer state-dependent pause, continue, reply, accept and stop controls. |
| Canvas strip, canvas and PDF references | Inspector and reader existed, missing transcript references | Show canvases together and open the selected versioned canvas. Resolve UUID fences in assistant replies. Load PDF metadata, use the native reader or open Library. |
| Knowledge entities and sources | Ordinary Markdown links | Reuse the client parsers for page references and trailing source lists. Resolve page titles, folders and edit times, deduplicate references and include structured citations. Limit external destinations to validated web URLs. |
| Audio and video | Library and attachment previews | Anchor jobs to a message where possible. Show progress, errors, audio cancellation, native playback and Library navigation. Keep an unanchored job visible. |
| Live work, PR pipeline and sandbox handoff | Existing work log, scenes and inspector | Add per-turn gate checks, environment notices and recalled titles. The Mac host reports the local stack's preparation snapshot. Rust renders the stages and error state before work begins. |
| Rich cards, checklists, interactions, generated images, apps, mockups, asides and script details | Existing implementations | Reuse `shell/rich`, `media`, `research`, `activity` and `inspector`. Preserve the review flow for versioned mockups, literal invalid-fence fallback, work-log grouping and thread inspector. |

## State, safety and verification

* The first load, refresh, return to a chat and turn transitions reconcile card data. Changes from the event stream are coalesced by source. A reconnect or lagged stream requests a full refresh. Active work also has a five-second fallback on the selected chat. A failed list retains the last display, disables its actions and offers a retry. Other lists remain usable.
* A decision captures the reviewed record. The window, account, document, chat, archived state and exact record must still match before sending. A positive skill decision requires a clean guard with no findings. An explicit confirmation precedes the fresh read. Failed or timed-out writes are never automatically replayed. Final authorization and conflict handling remain server responsibilities.
* `shell/proposals/tests.rs` includes a GPUI interaction test covering an empty transcript, a failing unrelated endpoint, cancellation, a changed skill body, and exactly one confirmed POST. Contract tests cover unassigned and foreign chats, guard findings, removal, VM scopes, connector digests, calendar batches, goal and workflow actions, placement and stale responses.
* `shell/rich/embeds.rs` and `references.rs` exercise UUIDs, source lists, deduplication and literal code. `shell/activity/progress.rs` covers lifecycle-only turns and replay. `live/network.rs` checks confinement of media paths. Run the full desktop suite with `cargo +stable test --locked --features snapshots` from this directory.
* Use `VESPER_GPUI_MOCK=skill` or `skill-locked` with the snapshot build for offline visual review. The authenticated `demo.py --workflows` scenario uses a throwaway database and fake harness. It covers chat and session behavior. The skill interaction test uses a controlled transport so it can deliberately change a proposal during confirmation.

## Differences that still need review

The Mac reader replaces the separate Quick Look popover for chat media. Configuration details use literal structured previews. Calendar events have individual cards with a batch action on the final row. Goal contracts use inline fields for verifier IDs and budgets in place of Swift’s popover pickers. A card being listed here does not imply a pixel comparison or a live test of every service. In particular, exercise real device authorization, external OAuth providers, long-running jobs and first-run sandbox download on a signed build before claiming full visual or service parity.
