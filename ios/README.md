# Vesper iPhone Companion

Native SwiftUI companion app for a Vesper server, sharing `VesperCore` directly from `../macos`. It connects to any Vesper server on its own: a standalone `vesper serve` (for example on GKE behind Tailscale) or the desktop app.

## What it does
- **Sign in with a server address:** Enter the server's `https://` address (for example `vesper.tailnet.ts.net`). The app opens the server's approval page in an in-app Safari sheet, you approve this iPhone with your passkey, and the server issues a revocable, companion-scoped bearer token stored in the iOS Keychain. The server's certificate is checked by iOS like any website's, so renewals need nothing from you.
- **QR pairing (optional, Mac app on the same Wi-Fi):** The Mac app running its built-in server shows a pairing QR code (**Settings → iPhone Companion → Pair iPhone**). It carries the app's self-signed listener, whose certificate (SHA-256) the iPhone pins. The Mac app doesn't show one while it is connected to a remote server; sign in by address instead. A standalone server's pairing-code API can also mint a QR that carries its address.
- **Desktop app only: Local Wi-Fi ↔ Tailscale failover:** When paired by QR with the desktop app, it finds it via Bonjour (`_vesper._tcp`) / saved LAN IPs on home Wi-Fi and falls back to Tailscale MagicDNS / Tailscale IP when away.
- **Tabs:**
  - **Chats:** Live SSE updates, full desktop chat visualizations (charts, stats, diffs, timelines, graphs, data tables, Mermaid/SVG/interactive HTML and more), live persona working and step cards, inline Push Request and Tool Approval cards, Camera and Photo Library attachments, plus edit, aside and fork from a message's context menu.
  - **Needs You:** Pending approvals and questions waiting on you, with a badge count.
  - **Knowledge:** Search and browse pages by folder, open today's daily note, read pages with tappable `[[wikilinks]]` and backlinks, edit in plain Markdown (a stale save is refused instead of overwriting the server's newer version; review-first pages turn the edit into a suggestion), and file Inbox captures into a folder.
  - **Activity:** Runs and work in progress.
  - **Background Tasks:** Open from Activity or More to see check status and background task decisions in Needs You. With Background Tasks enabled on the server, delegate a task to a persona, review its contract, then explicitly release it to start the first check.
  - **More:** Spaces, **Learn** (review due flashcards by deck: reveal, then rate Again/Hard/Good/Easy), **Library** (images, files, videos and saved links, with previews, share and read/unread for links), Quick Capture, and Server Connection (address, active route and sign-out).
- **Share extension:** "Vesper" in any app's share sheet takes a link, text or up to five images and lets you **Save Link** or **Capture Note** (both filed in your Knowledge Inbox), **Upload to Library** (images, resized to at most 2048 px), or **Send to Chat** (a recent chat, or a new chat with a persona; images go along as attachments). It uses the app's sign-in and the same server trust, so sign in to the app first. It can't queue offline: when the server is unreachable it says so and offers a retry.
- **Shortcuts, Siri and the Action button:** the app's App Shortcuts appear in Shortcuts and Spotlight with no setup:
  - **Capture to Vesper** (text): saves to your Knowledge Inbox in the background; if the server is unreachable it opens the capture sheet with the text so it can be queued.
  - **Ask a Persona** (persona, prompt): starts a chat with that persona and opens it.
  - **Delegate a Task** (task, optional persona) opens the draft for review. **Open Tasks** shows status and decisions.
  - **Open Needs You** and **Open Chat** (one of your recent chats).

  To put one on the Action button: **Settings → Action Button → Shortcut**, then pick the Vesper shortcut.
- **Links the app opens:**
  - `vesper://chat/<uuid>`, `vesper://page/<uuid>` (a Knowledge page), `vesper://run/<uuid>`, `vesper://tasks` (legacy `vesper://wisps` also supported), `vesper://inbox` (Needs You), `vesper://mission` (Activity), `vesper://capture` (the capture sheet). Tickets and epics open Activity.
  - `vesper-pair://v1?data=…`: the pairing link in a Vesper pairing QR code; scanning it with the Camera app opens Vesper ready to pair.

## Building & running on your iPhone
1. From the repository root, run `make build-rust-apple` once: it builds the `VesperClientFFI` libraries and Swift bindings the Xcode project links. Then open `ios/VesperCompanion.xcodeproj` in Xcode. The **VesperCompanion** scheme refreshes them before each build, so the first build after a pull that changes the Rust client takes longer. If Swift reports a missing Rust type or member (`Cc…`, `cc…`), the refresh probably failed: Xcode doesn't show that, so check `macos/staged/xcode-rust-ffi.log` or run `make build-rust-apple`.
2. For **VesperCompanion**, **VesperShare**, and **VesperWidgets** targets → **Signing & Capabilities**: choose your team. If you change the bundle identifiers, keep the extensions as `<app id>.share` and `<app id>.widgets`. Both `VesperCompanion` and `VesperShare` have **Keychain Sharing** with the group `com.liamphmurphy.vesper.companion`; keep it identical in both, since that's how the share extension reads the pairing.
3. Connect your iPhone (or select an iOS Simulator) and press **Run** (`⌘R`) with the **VesperCompanion** scheme; both extensions are built and embedded with it.
4. In the app, enter your server's address and tap **Sign In**, then approve the iPhone on the page that opens (sign in with your passkey if asked). The server must be reachable from the phone over `https://` with a publicly trusted certificate, which a Tailscale Ingress (`*.ts.net`) provides; turn Tailscale on on the phone first.
5. Pairing with the Mac app's built-in server instead? Open **Other ways to connect** on the phone and scan the code from **Settings → iPhone Companion → Pair iPhone** on the Mac.

On a standalone `vesper serve`, phone access is on by default; set `COMPANION_ENABLED=false` to refuse phones. For its pairing QR codes, set `PUBLIC_URL` to the server's `https://` address. Signing in by address doesn't need it.

Pairings made before the share extension existed carry over: the first launch moves the saved server details into the shared Keychain.

## Background Tasks on Apple Watch and the Lock Screen
- The iPhone starts a Background Tasks Live Activity for checks in progress or decisions waiting for review. It updates through the paired connection while Vesper is active. Tap it to open the feed.
- The iPhone scheme embeds **VesperWatch** and **VesperWatchWidgets**. Sign both with the same team as the iPhone app and provision their shared App Group, `group.com.liamphmurphy.vesper.companion.watch`. Keep the Watch app’s companion bundle identifier set to the iPhone app’s bundle identifier.
- Choose **New Task** on Watch to dictate or type a task. **Send to iPhone** opens the composer with your words. Choose duration and persona on iPhone before drafting and releasing.
- Open Vesper on the paired Watch to read background task status and review specific run approvals. Decisions go through the authenticated iPhone connection using their original Needs You IDs. Other decisions can be reviewed in Needs You on iPhone.
- Add the Tasks complication from the Watch face editor. It shows aggregate counts from the last update and opens the Watch app. Decision details are fetched when you open Vesper on Watch.

The Watch message tests run on macOS with `ios/Tests/test-wisps.sh`; the background task feed, draft and release rules are tested in `macos/Tests/VesperCoreTests/CompanionWispsTests.swift`.

## Direct APNs Push Notifications & Live Activities (paid Apple Developer Program)
With a paid Apple Developer Program account, the Vesper server signs HTTP/2 requests directly with your `.p8` APNs Auth Key (encrypted at rest via `SECRETS_KEY`, with no third-party push relay):
1. In the Apple Developer Portal (**Certificates, Identifiers & Profiles → Keys → +**), create an **Apple Push Notifications service (APNs)** key and download `AuthKey_<KEYID>.p8`.
2. In Xcode, switch `VesperCompanion`, `VesperShare`, and `VesperWidgets` to your paid Team (`VesperCompanion.entitlements` already includes `aps-environment`, and `Info.plist` enables `NSSupportsLiveActivities`), then run on your iPhone (or archive to TestFlight). The app automatically registers its APNs token (`PUT /api/v1/companion/push-token`) and ActivityKit push-to-start token (`PUT /api/v1/companion/live-activity-start-token`).
3. Configure APNs on the server via `PUT /api/v1/companion/apns` (`team_id`, `key_id`, `bundle_id`, `private_key_p8`) and verify delivery with `POST /api/v1/companion/apns/test`.
4. New **Needs You** items (run approvals, `request_push` PR approvals, persona questions, failed runs) arrive in the background with Lock Screen / Apple Watch **Approve**, **Decline**, and inline **Reply** actions.
5. Active agent runs appear on the **Lock Screen** and **Dynamic Island** (showing the persona, run title, elapsed timer, step progress, tool count, and **Needs You** status). While the app is open, `LiveActivityManager` reconciles local Live Activities directly; when locked or suspended, the server starts, updates, and ends them over APNs (`apns-push-type: liveactivity`). Tapping the Live Activity opens the run or chat directly in Vesper.

## Free Apple ID (Personal Team) limits
- **Apps expire after 7 days.** Re-run from Xcode each week, or sideload with [AltStore](https://altstore.io) / [SideStore](https://sidestore.io), which refresh the signature in the background.
- **Ten App IDs per week.** The app and its share extension use two.
- **No push notifications.** Personal Teams can't use the Push Notifications capability, so Needs You updates arrive while the app is open (live over SSE). Push is deferred until a paid developer account.
- The basic iPhone companion uses Keychain Sharing, plus App Intents (which need no entitlement). The Watch complication additionally requires the App Group above.
